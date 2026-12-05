//! Project-level compilation.
//!
//! A project is a directory of `.sqi` files. Each file declares its module;
//! imports are resolved by module name, dependencies are topologically sorted,
//! public exports become the external symbol table, and each module is checked
//! and lowered separately before the LLVM IR files are linked together.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use saqima_ast::Module;
use saqima_codegen_llvm::{
    compile_ir_text_to_object, emit_llvm_ir_from_canonical, link_llvm_ir, link_object_files,
    link_relocatable_objects, CodegenError, CodegenOptions,
};
use saqima_common::{hash_canonical_json, hash_str, ContentHash, Diagnostic, Span};
use saqima_interface::ModuleInterface;
use saqima_ir::CanonicalModule;
use saqima_parser::parse_module;
use saqima_query::{QueryDatabase, QueryError, QueryKey};
use saqima_typeck::{
    collect_exports, exports_from_program, Externals, TypeChecker, TypedBlock, TypedExpr,
    TypedExprKind, TypedProgram, TypedStmt,
};

use crate::debug_map_from_program;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::thin_lto::{ThinLtoIndex, ThinLtoModule};
use crate::{CompilerFingerprint, QueryBodyCache};

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("parse error in {path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("duplicate module `{0}`")]
    DuplicateModule(String),
    #[error("module `{module}` imports missing module `{dependency}`")]
    MissingImport { module: String, dependency: String },
    #[error(
        "module `{module}` uses unsupported import `{import}`: selective item imports are not implemented; import the module by name"
    )]
    UnsupportedImport { module: String, import: String },
    #[error("dependency cycle: {0}")]
    Cycle(String),
    #[error("type check failed:\n{0}")]
    TypeCheck(String),
    #[error("code generation failed: {0}")]
    Codegen(String),
    #[error("query database error: {0}")]
    Query(#[from] QueryError),
    #[error("encoding error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("ThinLTO error: {0}")]
    ThinLto(String),
}

#[derive(Debug, Clone)]
pub struct ProjectModule {
    pub name: String,
    pub path: PathBuf,
    pub source: String,
    pub ast: Module,
    pub interface: Option<ModuleInterface>,
    pub interface_hash: Option<ContentHash>,
    pub exports: Externals,
    pub export_diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone)]
pub struct ProjectModuleCheck {
    pub name: String,
    pub path: PathBuf,
    pub interface: ModuleInterface,
    pub interface_hash: ContentHash,
    pub program: Option<TypedProgram>,
    pub diagnostics: Vec<Diagnostic>,
    /// Public surface used by importers. Persisted in the project query cache
    /// so a dependent module can compute its environment hash without checking
    /// the dependency again.
    pub exports: Externals,
}

/// A function-level node in the project-wide dependency graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFunction {
    pub module: String,
    pub name: String,
    /// Hash of the function's source span (signature and body).
    pub fingerprint: ContentHash,
    /// `module::function` keys of functions this body calls.
    pub dependencies: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectGraph {
    pub functions: BTreeMap<String, ProjectFunction>,
}

impl ProjectGraph {
    pub fn dependencies_of(&self, key: &str) -> Option<&BTreeSet<String>> {
        self.functions
            .get(key)
            .map(|function| &function.dependencies)
    }
}

/// Module- and function-level reuse observed by an incremental project check.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectReuse {
    pub modules_reused: BTreeSet<String>,
    pub modules_checked: BTreeSet<String>,
    pub functions_reused: BTreeSet<String>,
    pub functions_checked: BTreeSet<String>,
}

impl ProjectReuse {
    pub fn module_reused(&self, module: &str) -> bool {
        self.modules_reused.contains(module)
    }

    pub fn function_reused(&self, module: &str, function: &str) -> bool {
        self.functions_reused
            .contains(&format!("{module}::{function}"))
    }
}

/// Per-module codegen/object reuse observed by an incremental project build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectCodegenReuse {
    pub ir_reused: BTreeSet<String>,
    pub ir_emitted: BTreeSet<String>,
    pub objects_reused: BTreeSet<String>,
    pub objects_compiled: BTreeSet<String>,
    /// The final executable was restored without rerunning the linker.
    pub link_reused: bool,
    /// `full`, `incremental` or `reused`.
    pub link_mode: String,
    pub link_key: Option<ContentHash>,
    /// Modules whose object identity changed since the previous link.
    pub changed_modules: BTreeSet<String>,
    /// Unchanged modules merged into a cached relocatable bundle.
    pub bundled_modules: BTreeSet<String>,
    /// A cached relocatable bundle was reused.
    pub bundle_reused: bool,
    /// Persisted ThinLTO index, when `thin_lto` is enabled.
    pub thin_lto_index: Option<ContentHash>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProjectLinkManifest {
    schema: u32,
    objects: BTreeMap<String, ContentHash>,
}

#[derive(Debug, Clone)]
struct ProjectObjectCache {
    root: PathBuf,
}

impl ProjectObjectCache {
    fn new(root: &Path) -> Result<Self, ProjectError> {
        std::fs::create_dir_all(root.join("ir")).map_err(|source| ProjectError::Io {
            path: root.join("ir"),
            source,
        })?;
        std::fs::create_dir_all(root.join("obj")).map_err(|source| ProjectError::Io {
            path: root.join("obj"),
            source,
        })?;
        for directory in ["links", "bundles", "thinlto"] {
            std::fs::create_dir_all(root.join(directory)).map_err(|source| ProjectError::Io {
                path: root.join(directory),
                source,
            })?;
        }
        Ok(Self {
            root: root.to_path_buf(),
        })
    }

    fn ir_path(&self, key: &ContentHash) -> PathBuf {
        self.root.join("ir").join(format!("{}.ll", key.to_hex()))
    }

    fn object_path(&self, key: &ContentHash) -> PathBuf {
        self.root.join("obj").join(format!("{}.o", key.to_hex()))
    }

    fn get_ir(&self, key: &ContentHash) -> Option<String> {
        let text = std::fs::read_to_string(self.ir_path(key)).ok()?;
        (!text.is_empty()).then_some(text)
    }

    fn put_ir(&self, key: &ContentHash, text: &str) -> Result<(), ProjectError> {
        let path = self.ir_path(key);
        let temp = path.with_extension(format!("tmp-{}", next_temp_id()));
        std::fs::write(&temp, text).map_err(|source| ProjectError::Io {
            path: temp.clone(),
            source,
        })?;
        std::fs::rename(&temp, &path).map_err(|source| ProjectError::Io { path, source })?;
        Ok(())
    }

    fn get_object(&self, key: &ContentHash) -> Option<PathBuf> {
        let path = self.object_path(key);
        let metadata = std::fs::metadata(&path).ok()?;
        (metadata.len() > 0).then_some(path)
    }

    fn put_object(&self, key: &ContentHash, source: &Path) -> Result<PathBuf, ProjectError> {
        let path = self.object_path(key);
        let temp = path.with_extension(format!("tmp-{}", next_temp_id()));
        std::fs::copy(source, &temp).map_err(|source| ProjectError::Io {
            path: temp.clone(),
            source,
        })?;
        std::fs::rename(&temp, &path).map_err(|source| ProjectError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(path)
    }

    fn link_output_id(&self, output: &Path) -> ContentHash {
        ContentHash::new(hash_str(&format!("link-output:{}", output.display())))
    }

    fn link_manifest_path(&self, output_id: &ContentHash) -> PathBuf {
        self.root
            .join("links")
            .join(format!("{}.json", output_id.to_hex()))
    }

    fn executable_path(&self, link_key: &ContentHash) -> PathBuf {
        self.root
            .join("links")
            .join(format!("exe-{}.bin", link_key.to_hex()))
    }

    fn thin_lto_path(&self, digest: &ContentHash) -> PathBuf {
        self.root
            .join("thinlto")
            .join(format!("{}.json", digest.to_hex()))
    }

    fn put_thin_lto_index(&self, index: &ThinLtoIndex) -> Result<PathBuf, ProjectError> {
        index.store(&self.thin_lto_path(&index.digest))
    }

    fn bundle_path(&self, bundle_key: &ContentHash) -> PathBuf {
        self.root
            .join("bundles")
            .join(format!("{}.o", bundle_key.to_hex()))
    }

    fn read_link_manifest(&self, output_id: &ContentHash) -> Option<ProjectLinkManifest> {
        let text = std::fs::read_to_string(self.link_manifest_path(output_id)).ok()?;
        let manifest: ProjectLinkManifest = serde_json::from_str(&text).ok()?;
        (manifest.schema == 1).then_some(manifest)
    }

    fn write_link_manifest(
        &self,
        output_id: &ContentHash,
        objects: &BTreeMap<String, ContentHash>,
    ) -> Result<(), ProjectError> {
        let path = self.link_manifest_path(output_id);
        let temp = path.with_extension(format!("tmp-{}", next_temp_id()));
        let manifest = ProjectLinkManifest {
            schema: 1,
            objects: objects.clone(),
        };
        let bytes = serde_json::to_vec(&manifest)?;
        std::fs::write(&temp, bytes).map_err(|source| ProjectError::Io {
            path: temp.clone(),
            source,
        })?;
        std::fs::rename(&temp, &path).map_err(|source| ProjectError::Io { path, source })?;
        Ok(())
    }

    fn get_executable(&self, link_key: &ContentHash) -> Option<PathBuf> {
        let path = self.executable_path(link_key);
        let metadata = std::fs::metadata(&path).ok()?;
        (metadata.len() > 0).then_some(path)
    }

    fn put_executable(
        &self,
        link_key: &ContentHash,
        output: &Path,
    ) -> Result<PathBuf, ProjectError> {
        let path = self.executable_path(link_key);
        let temp = path.with_extension(format!("tmp-{}", next_temp_id()));
        std::fs::copy(output, &temp).map_err(|source| ProjectError::Io {
            path: temp.clone(),
            source,
        })?;
        std::fs::rename(&temp, &path).map_err(|source| ProjectError::Io {
            path: path.clone(),
            source,
        })?;
        let dsym = dsym_path(output);
        if dsym.is_dir() {
            copy_dsym(&dsym, &dsym_path(&path))?;
        }
        Ok(path)
    }

    fn get_bundle(&self, bundle_key: &ContentHash) -> Option<PathBuf> {
        let path = self.bundle_path(bundle_key);
        let metadata = std::fs::metadata(&path).ok()?;
        (metadata.len() > 0).then_some(path)
    }

    fn put_bundle(&self, bundle_key: &ContentHash, source: &Path) -> Result<PathBuf, ProjectError> {
        let path = self.bundle_path(bundle_key);
        let temp = path.with_extension(format!("tmp-{}", next_temp_id()));
        std::fs::copy(source, &temp).map_err(|source| ProjectError::Io {
            path: temp.clone(),
            source,
        })?;
        std::fs::rename(&temp, &path).map_err(|source| ProjectError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(path)
    }
}

fn next_temp_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn module_temp_object() -> PathBuf {
    std::env::temp_dir().join(format!(
        "saqima-module-{}-{}.o",
        std::process::id(),
        next_temp_id()
    ))
}

#[derive(Debug, Clone)]
pub struct ProjectCheck {
    pub modules: Vec<ProjectModuleCheck>,
    pub diagnostics: Vec<Diagnostic>,
    /// Project-wide function calls, including cross-module edges.
    pub graph: ProjectGraph,
    /// Present for an incremental check backed by a query database.
    pub reuse: Option<ProjectReuse>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedProjectModule {
    interface: ModuleInterface,
    interface_hash: ContentHash,
    diagnostics: Vec<Diagnostic>,
    program: Option<TypedProgram>,
    exports: Externals,
}

impl ProjectCheck {
    pub fn is_ok(&self) -> bool {
        self.diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.is_error())
    }

    /// Lower every checked module to LLVM IR without linking. This keeps
    /// `saq check <project>` aligned with what `saq build` can actually emit.
    pub fn codegen_preflight(&self) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let options = CodegenOptions::default();
        for module in &self.modules {
            let Some(program) = &module.program else {
                continue;
            };
            let canonical = CanonicalModule::from_typed(program);
            if let Err(error) = emit_llvm_ir_from_canonical(&canonical, &options) {
                diagnostics.push(Diagnostic::error(
                    "SAQ3001",
                    format!(
                        "codegen preflight failed for module `{}`: {error}",
                        module.name
                    ),
                    Span::empty(0),
                ));
            }
        }
        diagnostics
    }

    pub fn module(&self, name: &str) -> Option<&ProjectModuleCheck> {
        self.modules.iter().find(|module| module.name == name)
    }
}

type DiagnosticKey = (String, Option<(usize, usize)>, String);

#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub modules: BTreeMap<String, ProjectModule>,
    pub dependencies: BTreeMap<String, Vec<String>>,
    pub order: Vec<String>,
}

impl Project {
    pub fn load(root: impl AsRef<Path>) -> Result<Self, ProjectError> {
        Self::load_with_extra_roots(root, &[])
    }

    /// Load the root project plus source roots supplied by path dependencies.
    pub fn load_with_extra_roots(
        root: impl AsRef<Path>,
        extra_roots: &[PathBuf],
    ) -> Result<Self, ProjectError> {
        let root = root.as_ref().to_path_buf();
        let mut paths = Vec::new();
        let mut seen = BTreeSet::new();
        collect_sqi_files(&root, &mut paths, &mut seen)?;
        for extra in extra_roots {
            collect_sqi_files(extra, &mut paths, &mut seen)?;
        }
        paths.sort();

        let mut modules = BTreeMap::new();
        for path in paths {
            let source = std::fs::read_to_string(&path).map_err(|source| ProjectError::Io {
                path: path.clone(),
                source,
            })?;
            let parsed = parse_module(&source);
            if let Some(error) = parsed.errors.first() {
                return Err(ProjectError::Parse {
                    path,
                    message: format!("{} at {}", error.message, error.span),
                });
            }
            let ast = parsed.module.expect("parse success returns a module");
            let name = ast.name.as_dotted_string();
            if name.is_empty() {
                return Err(ProjectError::Parse {
                    path,
                    message: "module name is empty".to_string(),
                });
            }
            if modules.contains_key(&name) {
                return Err(ProjectError::DuplicateModule(name));
            }
            let (exports, export_diagnostics) = collect_exports(&ast);
            modules.insert(
                name.clone(),
                ProjectModule {
                    name,
                    path,
                    source,
                    interface: Some(ModuleInterface::from_ast(&ast)),
                    interface_hash: None,
                    ast,
                    exports,
                    export_diagnostics,
                },
            );
        }

        if modules.is_empty() {
            return Err(ProjectError::Parse {
                path: root,
                message: "project contains no .sqi files".to_string(),
            });
        }

        let mut dependencies = BTreeMap::new();
        for (name, module) in &modules {
            let mut deps = BTreeSet::new();
            for import in &module.ast.imports {
                if !import.items.is_empty() {
                    return Err(ProjectError::UnsupportedImport {
                        module: name.clone(),
                        import: import.path.as_dotted_string(),
                    });
                }
                let dependency = import.path.as_dotted_string();
                if dependency.starts_with("std.") {
                    continue;
                }
                if !modules.contains_key(&dependency) {
                    return Err(ProjectError::MissingImport {
                        module: name.clone(),
                        dependency,
                    });
                }
                deps.insert(dependency);
            }
            dependencies.insert(name.clone(), deps.into_iter().collect());
        }

        let mut project = Self {
            root,
            modules,
            dependencies,
            order: Vec::new(),
        };
        project.order = topological_order(&project.modules, &project.dependencies)?;
        project.fill_interfaces();
        Ok(project)
    }

    fn fill_interfaces(&mut self) {
        let mut hashes: BTreeMap<String, ContentHash> = BTreeMap::new();
        for name in &self.order {
            let Some(module) = self.modules.get(name) else {
                continue;
            };
            let mut interface = ModuleInterface::from_ast(&module.ast);
            for dependency in self.dependencies.get(name).into_iter().flatten() {
                if let Some(hash) = hashes.get(dependency) {
                    if let Some(entry) = interface
                        .dependencies
                        .iter_mut()
                        .find(|entry| entry.path.replace("::", ".") == *dependency)
                    {
                        entry.interface_hash = Some(*hash);
                    }
                }
            }
            let hash = interface.interface_content_hash();
            hashes.insert(name.clone(), hash);
            if let Some(module) = self.modules.get_mut(name) {
                module.interface = Some(interface);
                module.interface_hash = Some(hash);
            }
        }
    }

    pub fn check(&self) -> ProjectCheck {
        self.check_with_cache(None)
            .expect("non-incremental project check cannot fail")
    }

    /// Check the project with a persistent module/function cache.
    ///
    /// The cache key for a module covers its source plus the exported surface
    /// of its direct dependencies. Function bodies are additionally cached by
    /// the checker's per-function dependency map, so changing one imported
    /// signature only re-checks the bodies that recorded it.
    pub fn check_incremental(
        &self,
        database: Arc<Mutex<QueryDatabase>>,
    ) -> Result<ProjectCheck, ProjectError> {
        self.check_with_cache(Some(database))
    }

    fn check_with_cache(
        &self,
        database: Option<Arc<Mutex<QueryDatabase>>>,
    ) -> Result<ProjectCheck, ProjectError> {
        let fingerprint = CompilerFingerprint::current().as_string();
        let mut modules = Vec::new();
        let mut globals = Vec::new();
        let mut exports_by_name: BTreeMap<String, Externals> = BTreeMap::new();
        let mut interface_hashes: BTreeMap<String, ContentHash> = BTreeMap::new();
        let mut reuse = ProjectReuse::default();

        for name in &self.order {
            let Some(module) = self.modules.get(name) else {
                continue;
            };
            let mut externals = Externals::default();
            let mut diagnostics = Vec::new();
            let mut dependency_export_hashes = BTreeMap::new();
            let mut dependency_interfaces = BTreeMap::new();
            for dependency in self.dependencies.get(name).into_iter().flatten() {
                let dependency_exports = exports_by_name
                    .get(dependency)
                    .cloned()
                    .or_else(|| {
                        self.modules
                            .get(dependency)
                            .map(|module| module.exports.clone())
                    })
                    .unwrap_or_default();
                if let Err(message) = externals.merge(&dependency_exports) {
                    diagnostics.push(Diagnostic::error("SAQ2001", message, Span::empty(0)));
                }
                if database.is_some() {
                    dependency_export_hashes.insert(
                        dependency.clone(),
                        ContentHash::new(hash_canonical_json(&dependency_exports)?),
                    );
                    if let Some(hash) = interface_hashes.get(dependency) {
                        dependency_interfaces.insert(dependency.clone(), *hash);
                    }
                }
            }

            let interface = module
                .interface
                .clone()
                .unwrap_or_else(|| ModuleInterface::from_ast(&module.ast));
            let interface_hash = module
                .interface_hash
                .unwrap_or_else(|| interface.interface_content_hash());

            let mut cache_key = None;
            let mut cached_module = None;
            if let Some(database) = &database {
                let input_hash = ContentHash::new(hash_canonical_json(&(
                    ContentHash::new(hash_str(&module.source)),
                    &dependency_export_hashes,
                    &dependency_interfaces,
                ))?);
                let key = QueryKey::new(
                    "project-check",
                    name.clone(),
                    input_hash,
                    fingerprint.clone(),
                );
                let bytes = database
                    .lock()
                    .ok()
                    .and_then(|mut database| database.get(&key).ok().flatten());
                if let Some(bytes) = bytes {
                    if let Ok(cached) = serde_json::from_slice::<CachedProjectModule>(&bytes) {
                        if cached.interface_hash == interface_hash
                            && cached
                                .program
                                .as_ref()
                                .map(|program| program.module == *name)
                                .unwrap_or(true)
                        {
                            cached_module = Some(cached);
                        }
                    }
                }
                cache_key = Some(key);
            }

            if let Some(cached) = cached_module {
                diagnostics.extend(cached.diagnostics);
                let exports = cached.exports;
                exports_by_name.insert(name.clone(), exports.clone());
                interface_hashes.insert(name.clone(), interface_hash);
                if let Some(program) = &cached.program {
                    for function in program.functions.keys().chain(program.methods.keys()) {
                        reuse.functions_reused.insert(format!("{name}::{function}"));
                    }
                }
                reuse.modules_reused.insert(name.clone());
                globals.extend(diagnostics.clone());
                modules.push(ProjectModuleCheck {
                    name: name.clone(),
                    path: module.path.clone(),
                    interface,
                    interface_hash,
                    program: cached.program,
                    diagnostics,
                    exports,
                });
                continue;
            }

            let mut checker = TypeChecker::with_externals(module.ast.clone(), externals)
                .with_source(module.source.clone());
            if let Some(database) = &database {
                let cache = QueryBodyCache::new(
                    Arc::clone(database),
                    fingerprint.clone(),
                    Arc::new(AtomicU64::new(0)),
                    Arc::new(AtomicU64::new(0)),
                    Arc::new(AtomicU64::new(0)),
                );
                checker = checker.with_body_cache(Box::new(cache));
            }
            let checked = checker.run();
            diagnostics.extend(checked.diagnostics);
            for function in &checked.reused_bodies {
                reuse.functions_reused.insert(format!("{name}::{function}"));
            }
            for function in &checked.rechecked_bodies {
                reuse
                    .functions_checked
                    .insert(format!("{name}::{function}"));
            }
            let exports = checked
                .program
                .as_ref()
                .map(exports_from_program)
                .unwrap_or_else(|| module.exports.clone());
            exports_by_name.insert(name.clone(), exports.clone());
            interface_hashes.insert(name.clone(), interface_hash);
            if let Some(key) = &cache_key {
                let cached = CachedProjectModule {
                    interface: interface.clone(),
                    interface_hash,
                    diagnostics: diagnostics.clone(),
                    program: checked.program.clone(),
                    exports: exports.clone(),
                };
                let bytes = serde_json::to_vec(&cached)?;
                if let Some(database) = &database {
                    if let Ok(mut database) = database.lock() {
                        let _ = database.put(key, &bytes);
                    }
                }
            }
            reuse.modules_checked.insert(name.clone());
            globals.extend(diagnostics.clone());
            modules.push(ProjectModuleCheck {
                name: name.clone(),
                path: module.path.clone(),
                interface,
                interface_hash,
                program: checked.program,
                diagnostics,
                exports,
            });
        }

        fill_codegen_closure(&mut modules);
        for module in modules.iter_mut() {
            let Some(program) = &module.program else {
                continue;
            };
            let mut existing: std::collections::BTreeSet<DiagnosticKey> = module
                .diagnostics
                .iter()
                .map(|diagnostic| {
                    (
                        diagnostic.code.clone(),
                        diagnostic.span.map(|span| (span.start, span.end)),
                        diagnostic.message.clone(),
                    )
                })
                .collect();
            for diagnostic in saqima_typeck::check_ownership(program) {
                let key = (
                    diagnostic.code.clone(),
                    diagnostic.span.map(|span| (span.start, span.end)),
                    diagnostic.message.clone(),
                );
                if existing.insert(key) {
                    globals.push(diagnostic.clone());
                    module.diagnostics.push(diagnostic);
                }
            }
        }
        let graph = self.build_graph(&modules);
        Ok(ProjectCheck {
            modules,
            diagnostics: globals,
            graph,
            reuse: database.is_some().then_some(reuse),
        })
    }

    fn build_graph(&self, modules: &[ProjectModuleCheck]) -> ProjectGraph {
        let mut graph = ProjectGraph::default();
        for checked in modules {
            let Some(program) = &checked.program else {
                continue;
            };
            let source = self
                .modules
                .get(&checked.name)
                .map(|module| module.source.as_str())
                .unwrap_or("");
            for function in program.functions.values().chain(program.methods.values()) {
                let key = format!("{}::{}", function.module, function.name);
                let span_text = source
                    .get(function.span.start..function.span.end)
                    .unwrap_or("");
                let fingerprint = ContentHash::new(hash_str(&format!("{key}:{span_text}")));
                let mut dependencies = BTreeSet::new();
                collect_block_dependencies(&function.body, &function.module, &mut dependencies);
                for expr in function.requires.iter().chain(function.ensures.iter()) {
                    collect_expr_dependencies(expr, &function.module, &mut dependencies);
                }
                graph.functions.insert(
                    key,
                    ProjectFunction {
                        module: function.module.clone(),
                        name: function.name.clone(),
                        fingerprint,
                        dependencies,
                    },
                );
            }
        }
        graph
    }

    /// Check, lower every module and link one executable.
    pub fn build(
        &self,
        output: &Path,
        options: &CodegenOptions,
    ) -> Result<ProjectCheck, ProjectError> {
        let check = self.check();
        self.build_checked(&check, output, options)?;
        Ok(check)
    }

    /// Lower and link an already checked project. This is the path used by the
    /// CLI after an incremental check so the graph/cache result is not
    /// recomputed.
    pub fn build_checked(
        &self,
        check: &ProjectCheck,
        output: &Path,
        options: &CodegenOptions,
    ) -> Result<(), ProjectError> {
        if !check.is_ok() {
            let messages = check
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.is_error())
                .map(|diagnostic| {
                    format!(
                        "{}: {} at {}",
                        diagnostic.code,
                        diagnostic.message,
                        diagnostic
                            .span
                            .map(|span| span.to_string())
                            .unwrap_or_else(|| "<no span>".to_string())
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Err(ProjectError::TypeCheck(messages));
        }

        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| ProjectError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
        }

        let temp = std::env::temp_dir();
        let mut ir_files = Vec::new();
        for module in &check.modules {
            let Some(program) = &module.program else {
                continue;
            };
            let module_options = module_codegen_options(options, module, program);
            let canonical = CanonicalModule::from_typed(program);
            let ir =
                emit_llvm_ir_from_canonical(&canonical, &module_options).map_err(codegen_error)?;
            // Parallel builds of different projects can share the system temp
            // directory, and module names repeat (`app.main`). Include the
            // output path and interface hash so two builds never overwrite or
            // remove each other's IR files.
            let unique = hash_str(&format!(
                "{}:{}:{}",
                output.display(),
                module.name,
                module.interface_hash
            ));
            let path = temp.join(format!(
                "saqima-{}-{}-{}.ll",
                std::process::id(),
                sanitize(&module.name),
                ContentHash::new(unique)
            ));
            std::fs::write(&path, ir).map_err(|source| ProjectError::Io {
                path: path.clone(),
                source,
            })?;
            ir_files.push(path);
        }

        let result = link_llvm_ir(&ir_files, output, options).map_err(codegen_error);
        for path in &ir_files {
            let _ = std::fs::remove_file(path);
        }
        result?;
        Ok(())
    }

    /// Lower and link a checked project with per-module IR and object caches.
    ///
    /// The IR cache is keyed by the canonical module (including the project
    /// body closure) and codegen options. The object cache is keyed by the
    /// emitted IR text plus codegen options, so an importer whose IR is
    /// unchanged after a private dependency edit reuses its object even when
    /// the IR had to be re-emitted.
    pub fn build_checked_cached(
        &self,
        check: &ProjectCheck,
        output: &Path,
        options: &CodegenOptions,
        cache_root: &Path,
    ) -> Result<ProjectCodegenReuse, ProjectError> {
        if !check.is_ok() {
            let messages = check
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.is_error())
                .map(|diagnostic| {
                    format!(
                        "{}: {} at {}",
                        diagnostic.code,
                        diagnostic.message,
                        diagnostic
                            .span
                            .map(|span| span.to_string())
                            .unwrap_or_else(|| "<no span>".to_string())
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Err(ProjectError::TypeCheck(messages));
        }
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| ProjectError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
        }

        let cache = ProjectObjectCache::new(cache_root)?;
        let output_id = cache.link_output_id(output);
        let previous_manifest = cache.read_link_manifest(&output_id);
        let mut reuse = ProjectCodegenReuse::default();
        let mut objects = Vec::new();
        for module in &check.modules {
            let Some(program) = &module.program else {
                continue;
            };
            let module_options = module_codegen_options(options, module, program);
            let canonical = CanonicalModule::from_typed(program);
            let ir_key = ContentHash::new(hash_canonical_json(&(
                canonical.content_hash(),
                &module_options,
                env!("CARGO_PKG_VERSION"),
            ))?);
            let ir = match cache.get_ir(&ir_key) {
                Some(ir) => {
                    reuse.ir_reused.insert(module.name.clone());
                    ir
                }
                None => {
                    let ir = emit_llvm_ir_from_canonical(&canonical, &module_options)
                        .map_err(codegen_error)?;
                    cache.put_ir(&ir_key, &ir)?;
                    reuse.ir_emitted.insert(module.name.clone());
                    ir
                }
            };

            let object_key = ContentHash::new(hash_canonical_json(&(
                ContentHash::new(hash_str(&ir)),
                &module_options,
                env!("CARGO_PKG_VERSION"),
            ))?);
            let object = match cache.get_object(&object_key) {
                Some(object) => {
                    reuse.objects_reused.insert(module.name.clone());
                    object
                }
                None => {
                    let temp = module_temp_object();
                    compile_ir_text_to_object(&ir, &module_options, &temp)
                        .map_err(codegen_error)?;
                    let cached = cache.put_object(&object_key, &temp)?;
                    let _ = std::fs::remove_file(&temp);
                    let _ = std::fs::remove_file(temp.with_extension("ll"));
                    reuse.objects_compiled.insert(module.name.clone());
                    cached
                }
            };
            objects.push((module.name.clone(), object, object_key));
        }

        let object_keys: BTreeMap<String, ContentHash> = objects
            .iter()
            .map(|(name, _, key)| (name.clone(), *key))
            .collect();
        if options.thin_lto {
            let modules = objects
                .iter()
                .map(|(name, _, key)| {
                    let module = check
                        .modules
                        .iter()
                        .find(|module| &module.name == name)
                        .ok_or_else(|| {
                            ProjectError::ThinLto(format!(
                                "checked project is missing module `{name}`"
                            ))
                        })?;
                    let mut exports = module
                        .interface
                        .items
                        .iter()
                        .filter_map(|item| match item {
                            saqima_interface::InterfaceItem::Function { name, .. } => {
                                Some(format!("fn:{name}"))
                            }
                            saqima_interface::InterfaceItem::Struct { name, .. } => {
                                Some(format!("type:{name}"))
                            }
                            saqima_interface::InterfaceItem::Enum { name, .. } => {
                                Some(format!("type:{name}"))
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    exports.sort();
                    let mut dependencies = module
                        .interface
                        .dependencies
                        .iter()
                        .map(|dependency| dependency.path.clone())
                        .collect::<Vec<_>>();
                    dependencies.sort();
                    dependencies.dedup();
                    let object_bytes = std::fs::read(&cache.get_object(key).ok_or_else(|| {
                        ProjectError::ThinLto(format!("object cache entry for `{name}` is missing"))
                    })?)
                    .map_err(|source| ProjectError::Io {
                        path: cache.object_path(key),
                        source,
                    })?;
                    let object_hash = ContentHash::new(saqima_common::hash_bytes(&object_bytes));
                    Ok(ThinLtoModule {
                        module: name.clone(),
                        object_hash,
                        cache_key: *key,
                        interface_hash: module.interface_hash,
                        exports,
                        dependencies,
                    })
                })
                .collect::<Result<Vec<_>, ProjectError>>()?;
            let index =
                ThinLtoIndex::new(modules, options, CompilerFingerprint::current().as_string())?;
            cache.put_thin_lto_index(&index)?;
            reuse.thin_lto_index = Some(index.digest);
        }
        let link_key = ContentHash::new(hash_canonical_json(&(
            &object_keys,
            options,
            env!("CARGO_PKG_VERSION"),
        ))?);
        reuse.link_key = Some(link_key);
        let changed_modules: BTreeSet<String> = object_keys
            .iter()
            .filter(|(name, key)| {
                previous_manifest
                    .as_ref()
                    .and_then(|manifest| manifest.objects.get(*name))
                    != Some(*key)
            })
            .map(|(name, _)| name.clone())
            .collect();
        reuse.changed_modules = changed_modules.clone();

        if let Some(cached) = cache.get_executable(&link_key) {
            std::fs::copy(&cached, output).map_err(|source| ProjectError::Io {
                path: output.to_path_buf(),
                source,
            })?;
            let cached_dsym = dsym_path(&cached);
            if cached_dsym.is_dir() {
                copy_dsym(&cached_dsym, &dsym_path(output))?;
            }
            reuse.link_reused = true;
            reuse.link_mode = "reused".to_string();
            reuse.changed_modules.clear();
            cache.write_link_manifest(&output_id, &object_keys)?;
            return Ok(reuse);
        }

        let unchanged: Vec<&(String, PathBuf, ContentHash)> = objects
            .iter()
            .filter(|(name, _, _)| !changed_modules.contains(name))
            .collect();
        let mut link_inputs = Vec::new();
        let mut link_mode = if options.thin_lto { "thin-lto" } else { "full" };
        if !options.thin_lto
            && previous_manifest.is_some()
            && !changed_modules.is_empty()
            && !unchanged.is_empty()
            && unchanged.len() >= 2
        {
            let bundle_items: Vec<(String, ContentHash)> = unchanged
                .iter()
                .map(|(name, _, key)| (name.clone(), *key))
                .collect();
            let bundle_key = ContentHash::new(hash_canonical_json(&(
                &bundle_items,
                options,
                env!("CARGO_PKG_VERSION"),
            ))?);
            if let Some(bundle) = cache.get_bundle(&bundle_key) {
                reuse.bundle_reused = true;
                link_inputs.push(bundle);
            } else {
                let temp = module_temp_object();
                let bundle_objects: Vec<PathBuf> = unchanged
                    .iter()
                    .map(|(_, object, _)| object.clone())
                    .collect();
                link_relocatable_objects(&bundle_objects, &temp, options).map_err(codegen_error)?;
                let bundle = cache.put_bundle(&bundle_key, &temp)?;
                let _ = std::fs::remove_file(&temp);
                link_inputs.push(bundle);
            }
            reuse.bundled_modules = unchanged.iter().map(|(name, _, _)| name.clone()).collect();
            for (name, object, _) in &objects {
                if changed_modules.contains(name) {
                    link_inputs.push(object.clone());
                }
            }
            link_mode = "incremental";
        } else {
            link_inputs = objects
                .iter()
                .map(|(_, object, _)| object.clone())
                .collect();
        }
        reuse.link_mode = link_mode.to_string();
        link_object_files(&link_inputs, output, options).map_err(codegen_error)?;
        cache.put_executable(&link_key, output)?;
        cache.write_link_manifest(&output_id, &object_keys)?;
        Ok(reuse)
    }
}

fn copy_dsym(from: &Path, to: &Path) -> Result<(), ProjectError> {
    fn copy_directory(from: &Path, to: &Path) -> std::io::Result<()> {
        if to.exists() {
            std::fs::remove_dir_all(to)?;
        }
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy_directory(&entry.path(), &target)?;
            } else {
                std::fs::copy(entry.path(), &target)?;
            }
        }
        Ok(())
    }
    if to.exists() {
        std::fs::remove_dir_all(to).map_err(|source| ProjectError::Io {
            path: to.to_path_buf(),
            source,
        })?;
    }
    copy_directory(from, to).map_err(|source| ProjectError::Io {
        path: to.to_path_buf(),
        source,
    })
}

fn dsym_path(executable: &Path) -> PathBuf {
    let mut name = executable.as_os_str().to_os_string();
    name.push(".dSYM");
    PathBuf::from(name)
}

fn module_codegen_options(
    options: &CodegenOptions,
    module: &ProjectModuleCheck,
    program: &TypedProgram,
) -> CodegenOptions {
    let mut module_options = options.clone();
    module_options.effect_runtime = program.functions.contains_key("main");
    module_options.task_runtime = program.functions.contains_key("main");
    if module_options.debug_info {
        if let Ok(source) = std::fs::read_to_string(&module.path) {
            module_options.debug_map = Some(debug_map_from_program(
                program,
                &source,
                module.path.display().to_string(),
            ));
        }
    }
    module_options
}

fn fill_codegen_closure(modules: &mut [ProjectModuleCheck]) {
    // Codegen closure: every module gets the bodies of every other module.
    // This lets an imported generic body call private generic helpers and lets
    // the importer emit the declarations it needs for non-generic helpers,
    // without exposing those names to type checking.
    let mut all_functions = BTreeMap::new();
    let mut all_methods = BTreeMap::new();
    for module in modules.iter() {
        if let Some(program) = &module.program {
            for function in program.functions.values() {
                all_functions.insert(
                    format!("{}::{}", function.module, function.name),
                    function.clone(),
                );
            }
            for function in program.methods.values() {
                all_methods.insert(
                    format!("{}::{}", function.module, function.name),
                    function.clone(),
                );
            }
        }
    }
    let all_ffi: std::collections::BTreeMap<_, _> = modules
        .iter()
        .filter_map(|module| module.program.as_ref())
        .flat_map(|program| program.ffi_functions.clone())
        .collect();
    let all_structs: std::collections::BTreeMap<_, _> = modules
        .iter()
        .filter_map(|module| module.program.as_ref())
        .flat_map(|program| program.structs.clone())
        .collect();
    let all_enums: std::collections::BTreeMap<_, _> = modules
        .iter()
        .filter_map(|module| module.program.as_ref())
        .flat_map(|program| program.enums.clone())
        .collect();
    for module in modules.iter_mut() {
        if let Some(program) = &mut module.program {
            program.ffi_functions.extend(all_ffi.clone());
            program.structs.extend(all_structs.clone());
            program.enums.extend(all_enums.clone());
            let local_prefix = format!("{}::", program.module);
            program.external_function_bodies = all_functions
                .iter()
                .filter(|(key, _)| !key.starts_with(&local_prefix))
                .map(|(key, function)| (key.clone(), function.clone()))
                .collect();
            program.external_method_bodies = all_methods
                .iter()
                .filter(|(key, _)| !key.starts_with(&local_prefix))
                .map(|(key, function)| (key.clone(), function.clone()))
                .collect();
        }
    }
}

fn collect_block_dependencies(block: &TypedBlock, module: &str, out: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        match stmt {
            TypedStmt::Let { init, .. } => {
                if let Some(init) = init {
                    collect_expr_dependencies(init, module, out);
                }
            }
            TypedStmt::Expr(expr) => collect_expr_dependencies(expr, module, out),
            TypedStmt::While { cond, body, .. } => {
                collect_expr_dependencies(cond, module, out);
                collect_block_dependencies(body, module, out);
            }
            TypedStmt::Loop { body, .. } => collect_block_dependencies(body, module, out),
            TypedStmt::For { iter, body, .. } => {
                collect_expr_dependencies(iter, module, out);
                collect_block_dependencies(body, module, out);
            }
            TypedStmt::Return(value, _) => {
                if let Some(value) = value {
                    collect_expr_dependencies(value, module, out);
                }
            }
            TypedStmt::Break(_) | TypedStmt::Continue(_) => {}
        }
    }
    if let Some(tail) = &block.tail {
        collect_expr_dependencies(tail, module, out);
    }
}

fn collect_expr_dependencies(expr: &TypedExpr, module: &str, out: &mut BTreeSet<String>) {
    match &expr.kind {
        TypedExprKind::Call {
            module: callee_module,
            function,
            args,
            ..
        } => {
            if !callee_module.is_empty() {
                out.insert(format!("{callee_module}::{function}"));
            } else if function != "<indirect>" && !function.contains("::") {
                out.insert(format!("{module}::{function}"));
            }
            for arg in args {
                collect_expr_dependencies(arg, module, out);
            }
        }
        TypedExprKind::Function(name) => {
            out.insert(format!("{module}::{name}"));
        }
        TypedExprKind::GenericFunction {
            module: function_module,
            name,
            ..
        } => {
            out.insert(format!("{function_module}::{name}"));
        }
        TypedExprKind::IndirectCall { callee, args } => {
            collect_expr_dependencies(callee, module, out);
            for arg in args {
                collect_expr_dependencies(arg, module, out);
            }
        }
        TypedExprKind::DynamicCall { receiver, args, .. } => {
            collect_expr_dependencies(receiver, module, out);
            for arg in args {
                collect_expr_dependencies(arg, module, out);
            }
        }
        TypedExprKind::DynCoerce { expr, .. }
        | TypedExprKind::Cast { expr }
        | TypedExprKind::Await { expr }
        | TypedExprKind::Try { expr, .. }
        | TypedExprKind::Unary { expr, .. }
        | TypedExprKind::Field { base: expr, .. } => {
            collect_expr_dependencies(expr, module, out);
        }
        TypedExprKind::Catch { body, handler, .. } => {
            collect_block_dependencies(body, module, out);
            collect_block_dependencies(handler, module, out);
        }
        TypedExprKind::HandleEffect { handler, body, .. } => {
            collect_expr_dependencies(handler, module, out);
            collect_block_dependencies(body, module, out);
        }
        TypedExprKind::EffectCall { args, .. } | TypedExprKind::Builtin { args, .. } => {
            for arg in args {
                collect_expr_dependencies(arg, module, out);
            }
        }
        TypedExprKind::SpawnTask { call, .. } => {
            collect_expr_dependencies(call, module, out);
        }
        TypedExprKind::CancelTask { task } | TypedExprKind::Resume { value: task } => {
            collect_expr_dependencies(task, module, out);
        }
        TypedExprKind::Binary { lhs, rhs, .. } => {
            collect_expr_dependencies(lhs, module, out);
            collect_expr_dependencies(rhs, module, out);
        }
        TypedExprKind::Assign { target, value } => {
            collect_expr_dependencies(target, module, out);
            collect_expr_dependencies(value, module, out);
        }
        TypedExprKind::Index { base, index } => {
            collect_expr_dependencies(base, module, out);
            collect_expr_dependencies(index, module, out);
        }
        TypedExprKind::Array(items) => {
            for item in items {
                collect_expr_dependencies(item, module, out);
            }
        }
        TypedExprKind::StructInit { fields, .. } => {
            for (_, value) in fields {
                collect_expr_dependencies(value, module, out);
            }
        }
        TypedExprKind::EnumInit { fields, .. } => {
            for value in fields {
                collect_expr_dependencies(value, module, out);
            }
        }
        TypedExprKind::If {
            cond,
            then_block,
            else_branch,
        } => {
            collect_expr_dependencies(cond, module, out);
            collect_block_dependencies(then_block, module, out);
            if let Some(else_branch) = else_branch {
                collect_expr_dependencies(else_branch, module, out);
            }
        }
        TypedExprKind::Match { scrutinee, arms } => {
            collect_expr_dependencies(scrutinee, module, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_expr_dependencies(guard, module, out);
                }
                collect_expr_dependencies(&arm.body, module, out);
            }
        }
        TypedExprKind::Block(block)
        | TypedExprKind::Scope { block }
        | TypedExprKind::Process { block } => collect_block_dependencies(block, module, out),
        TypedExprKind::Return(value) => {
            if let Some(value) = value {
                collect_expr_dependencies(value, module, out);
            }
        }
        TypedExprKind::Unit
        | TypedExprKind::Int(_)
        | TypedExprKind::Float(_)
        | TypedExprKind::Bool(_)
        | TypedExprKind::Char(_)
        | TypedExprKind::Str(_)
        | TypedExprKind::Local(_)
        | TypedExprKind::Break
        | TypedExprKind::Continue
        | TypedExprKind::Error => {}
    }
}

fn codegen_error(error: CodegenError) -> ProjectError {
    ProjectError::Codegen(error.to_string())
}

fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
        .collect()
}

fn collect_sqi_files(
    dir: &Path,
    out: &mut Vec<PathBuf>,
    seen: &mut BTreeSet<PathBuf>,
) -> Result<(), ProjectError> {
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    if !seen.insert(canonical) {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir).map_err(|source| ProjectError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| ProjectError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if matches!(
                name,
                "target" | ".git" | ".saqima" | "draft" | "node_modules"
            ) {
                continue;
            }
            collect_sqi_files(&path, out, seen)?;
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("sqi") {
            let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
            if seen.insert(canonical) {
                out.push(path);
            }
        }
    }
    Ok(())
}

fn topological_order(
    modules: &BTreeMap<String, ProjectModule>,
    dependencies: &BTreeMap<String, Vec<String>>,
) -> Result<Vec<String>, ProjectError> {
    let mut state: BTreeMap<String, u8> = BTreeMap::new();
    let mut order = Vec::new();
    let mut stack = Vec::new();

    for name in modules.keys() {
        visit(name, dependencies, &mut state, &mut order, &mut stack)?;
    }
    Ok(order)
}

fn visit(
    name: &str,
    dependencies: &BTreeMap<String, Vec<String>>,
    state: &mut BTreeMap<String, u8>,
    order: &mut Vec<String>,
    stack: &mut Vec<String>,
) -> Result<(), ProjectError> {
    match state.get(name).copied().unwrap_or(0) {
        2 => return Ok(()),
        1 => {
            stack.push(name.to_string());
            return Err(ProjectError::Cycle(stack.join(" -> ")));
        }
        _ => {}
    }
    state.insert(name.to_string(), 1);
    stack.push(name.to_string());
    if let Some(deps) = dependencies.get(name) {
        for dependency in deps {
            visit(dependency, dependencies, state, order, stack)?;
        }
    }
    stack.pop();
    state.insert(name.to_string(), 2);
    order.push(name.to_string());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use saqima_codegen_llvm::{CodegenOptions, OptLevel};

    use super::*;

    #[cfg(unix)]
    #[test]
    fn symlinked_sources_are_deduplicated() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib; pub fn value() -> i32 { 7 }",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("examples")).unwrap();
        symlink(
            dir.path().join("lib.sqi"),
            dir.path().join("examples/lib.sqi"),
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        assert_eq!(project.modules.len(), 1);
        assert!(project.modules.contains_key("lib"));
    }

    fn write_project(root: &Path) {
        let lib = root.join("src/lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(
            lib.join("math.sqi"),
            r#"
            module lib.math;
            pub struct Counter { pub value: i32 }
            pub struct Pair<T> { pub first: T, pub second: T }
            pub enum Choice<T> { None, Some(T) }
            pub enum Outcome { Empty, Pair(Pair<i32>), Labeled(Pair<i32>, i32) }
            pub trait Describe { fn describe(&self) -> i32; }
            pub effect Telemetry { fn record(event: String) -> i32; }
            impl Describe for Pair<i32> {
                fn describe(&self) -> i32 { self.first + self.second }
            }
            fn private_identity<T>(value: T) -> T { value }
            impl Counter {
                pub fn add(&mut self, delta: i32) -> i32 {
                    self.value = self.value + delta;
                    self.value
                }
                pub fn echo<T>(&self, value: T) -> T {
                    private_identity(value)
                }
            }
            impl<T> Pair<T> {
                pub fn first(&self) -> T { self.first }
            }
            pub fn make(value: i32) -> Counter {
                Counter { value }
            }
            pub fn make_pair<T>(first: T, second: T) -> Pair<T> {
                Pair<T> { first, second }
            }
            pub fn choose<T>(value: T) -> Choice<T> {
                Choice::Some(value)
            }
            pub fn make_outcome(pair: Pair<i32>) -> Outcome {
                Outcome::Pair(pair)
            }
            pub fn describe<T: Describe>(value: T) -> i32 {
                value.describe()
            }
            pub fn describe_dyn(value: &dyn Describe) -> i32 {
                value.describe()
            }
            pub fn trace() -> i32 !{Telemetry} {
                Telemetry.record("tick")
            }
            pub async fn compute(value: i32) -> i32 {
                await yield_now();
                value + 2
            }
            pub fn identity<T>(value: T) -> T { value }
            pub fn twice<T>(value: T) -> T { identity(value) }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("src/main.sqi"),
            r#"
            module app.main;
            import lib.math;
            struct Local { id: i32 }
            impl Describe for Local {
                fn describe(&self) -> i32 { self.id }
            }
            struct TelemetryHandler { value: i32 }
            impl Telemetry for TelemetryHandler {
                fn record(&self, event: String) -> i32 { self.value }
            }
            fn main() -> i32 {
                let pair: Pair<i32> = make_pair(40, 2);
                let base = twice(pair.first());
                let mut counter = make(base);
                let echoed = counter.echo(0);
                let choice: Choice<i32> = choose(pair.second);
                let extra = match choice {
                    Choice::Some(value) => value,
                    Choice::None => 0,
                };
                let outcome = make_outcome(Pair<i32> { first: 40, second: 2 });
                let described = match outcome {
                    Outcome::Pair(inner) => describe(inner),
                    Outcome::Labeled(inner, bonus) => inner.first + bonus,
                    Outcome::Empty => 0,
                };
                let _ = described;
                let dynamic_pair = describe_dyn(&pair);
                let local = Local { id: 5 };
                let dynamic_local = describe_dyn(&local);
                let _ = dynamic_pair + dynamic_local;
                let traced = handle Telemetry with TelemetryHandler { value: 7 } {
                    trace()
                };
                let _ = traced;
                let computed = compute(0);
                let _ = computed;
                counter.add(extra + echoed)
            }
            "#,
        )
        .unwrap();
    }

    fn options() -> CodegenOptions {
        CodegenOptions {
            opt_level: OptLevel::O0,
            debug_info: false,
            target: "host".to_string(),
            ..CodegenOptions::default()
        }
    }

    #[test]
    fn loads_and_orders_modules() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path());
        let project = Project::load(dir.path()).unwrap();
        assert_eq!(project.order, vec!["lib.math", "app.main"]);
        assert!(project.modules["lib.math"].interface_hash.is_some());
        let check = project.check();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
        assert_eq!(check.modules.len(), 2);
        let app = check
            .module("app.main")
            .unwrap()
            .program
            .as_ref()
            .expect("app program");
        assert!(app.external_methods.contains_key("Counter::add"));
        assert!(app.external_generic_functions.contains_key("identity"));
        assert!(app.external_generic_functions.contains_key("twice"));
        assert!(app.external_generic_methods.contains_key("Counter::echo"));
        assert!(app
            .external_function_bodies
            .values()
            .any(|function| function.name == "private_identity"));
    }

    #[test]
    fn builds_and_runs_a_multi_module_project() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path());
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok());
        let status = Command::new(&output).status().unwrap();
        assert_eq!(status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_trait_specialization() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            pub trait Show { fn show(&self) -> i32; }
            pub struct Wrapper<T> { pub value: T }
            pub struct Inner<T> { pub value: T }
            impl<T> Show for Wrapper<T> {
                fn show(&self) -> i32 { 1 }
            }
            impl<T> Show for Wrapper<Inner<T>> {
                fn show(&self) -> i32 { 2 }
            }
            impl Show for Wrapper<i32> {
                fn show(&self) -> i32 { 42 }
            }
            pub fn show_generic<T>(value: Wrapper<T>) -> i32 { value.show() }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib;
            fn describe<T: Show>(value: T) -> i32 { value.show() }
            fn main() -> i32 {
                let generic = Wrapper { value: true };
                let nested = Wrapper { value: Inner { value: true } };
                let specific = Wrapper { value: 7 };
                let dynamic_generic: &dyn Show = &generic;
                let dynamic_nested: &dyn Show = &nested;
                let dynamic_specific: &dyn Show = &specific;
                let ok = generic.show() == 1
                    && nested.show() == 2
                    && specific.show() == 42
                    && describe(generic) == 1
                    && describe(nested) == 2
                    && describe(specific) == 42
                    && show_generic(generic) == 1
                    && show_generic(nested) == 2
                    && show_generic(specific) == 42
                    && dynamic_generic.show() == 1
                    && dynamic_nested.show() == 2
                    && dynamic_specific.show() == 42;
                if ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let status = Command::new(&output).status().unwrap();
        assert_eq!(status.code(), Some(42));
    }

    fn incremental_database() -> Arc<Mutex<QueryDatabase>> {
        Arc::new(Mutex::new(QueryDatabase::open_in_memory().unwrap()))
    }

    fn write_three_module_project(root: &Path) {
        std::fs::write(
            root.join("lib.sqi"),
            r#"
            module lib;
            fn helper() -> i32 { 1 }
            pub fn base() -> i32 { helper() }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("other.sqi"),
            r#"
            module other;
            pub fn value() -> i32 { 7 }
            "#,
        )
        .unwrap();
        std::fs::write(
            root.join("main.sqi"),
            r#"
            module app;
            import lib;
            fn main() -> i32 { base() }
            "#,
        )
        .unwrap();
    }

    #[test]
    fn incremental_project_check_reuses_unchanged_modules() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let database = incremental_database();

        let first = Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();
        assert!(first.is_ok(), "{:?}", first.diagnostics);
        let reuse = first.reuse.as_ref().unwrap();
        assert_eq!(
            reuse.modules_checked,
            BTreeSet::from(["app".to_string(), "lib".to_string(), "other".to_string()])
        );
        assert!(reuse.modules_reused.is_empty());
        assert!(first
            .graph
            .dependencies_of("app::main")
            .unwrap()
            .contains("lib::base"));

        let second = Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();
        assert!(second.is_ok());
        let reuse = second.reuse.as_ref().unwrap();
        assert!(reuse.modules_checked.is_empty());
        assert_eq!(
            reuse.modules_reused,
            BTreeSet::from(["app".to_string(), "lib".to_string(), "other".to_string()])
        );
        assert!(reuse.functions_checked.is_empty());
        assert!(reuse.function_reused("app", "main"));
        assert!(reuse.function_reused("lib", "base"));
    }

    #[test]
    fn private_body_change_skips_importers_and_reuses_sibling_bodies() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let database = incremental_database();
        Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();

        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            fn helper() -> i32 { 2 }
            pub fn base() -> i32 { helper() }
            "#,
        )
        .unwrap();
        let check = Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
        let reuse = check.reuse.as_ref().unwrap();
        assert_eq!(reuse.modules_checked, BTreeSet::from(["lib".to_string()]));
        assert!(reuse.module_reused("app"));
        assert!(reuse.module_reused("other"));
        assert!(reuse.functions_checked.contains("lib::helper"));
        assert!(reuse.functions_reused.contains("lib::base"));
        assert!(reuse.function_reused("app", "main"));
    }

    #[test]
    fn imported_signature_change_rechecks_only_dependent_functions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib; pub fn base(a: i32) -> i32 { a + 1 }",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            fn caller(a: i32) -> i32 { base(a) }
            fn unrelated() -> i32 { 2 }
            fn main() -> i32 { caller(1) + unrelated() }
            "#,
        )
        .unwrap();
        let database = incremental_database();
        let first = Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();
        assert!(first.is_ok(), "{:?}", first.diagnostics);

        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib; pub fn base(a: i64) -> i64 { a + 1 }",
        )
        .unwrap();
        let check = Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();
        assert!(!check.is_ok());
        let reuse = check.reuse.as_ref().unwrap();
        assert!(reuse.modules_checked.contains("app"));
        assert!(reuse.functions_checked.contains("app::caller"));
        assert!(reuse.functions_reused.contains("app::unrelated"));
    }

    #[test]
    fn exported_layout_change_invalidates_stale_importer_program() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib; pub struct P { pub x: i32 } pub fn make() -> P { P { x: 1 } }",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            fn main() -> i32 { let p = make(); p.x }
            "#,
        )
        .unwrap();
        let database = incremental_database();
        let first = Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();
        assert!(first.is_ok(), "{:?}", first.diagnostics);

        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib; pub struct P { pub y: i32 } pub fn make() -> P { P { y: 1 } }",
        )
        .unwrap();
        let check = Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();
        assert!(!check.is_ok());
        assert!(check
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.is_error()));
        assert!(check
            .reuse
            .as_ref()
            .unwrap()
            .modules_checked
            .contains("app"));
    }

    #[test]
    fn public_generic_body_change_rechecks_importer_module() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib; pub fn identity<T>(value: T) -> T { value }",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            fn main() -> i32 { identity(1) }
            "#,
        )
        .unwrap();
        let database = incremental_database();
        Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();

        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib; pub fn identity<T>(value: T) -> T { let copy = value; copy }",
        )
        .unwrap();
        let check = Project::load(dir.path())
            .unwrap()
            .check_incremental(Arc::clone(&database))
            .unwrap();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
        let reuse = check.reuse.as_ref().unwrap();
        assert!(reuse.modules_checked.contains("app"));
        assert!(reuse.function_reused("app", "main"));
    }

    #[test]
    fn project_object_cache_reuses_unchanged_modules() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        let cache = dir.path().join("module-cache");
        let first_output = dir.path().join("app-first");
        let first = project
            .build_checked_cached(&check, &first_output, &options(), &cache)
            .unwrap();
        assert_eq!(
            first.objects_compiled,
            BTreeSet::from(["app".to_string(), "lib".to_string(), "other".to_string()])
        );
        assert!(first.objects_reused.is_empty());
        assert!(!first.link_reused);
        assert_eq!(first.link_mode, "full");
        assert_eq!(first.changed_modules.len(), 3);
        assert_eq!(
            Command::new(&first_output).status().unwrap().code(),
            Some(1)
        );

        let second_output = dir.path().join("app-second");
        let second = project
            .build_checked_cached(&check, &second_output, &options(), &cache)
            .unwrap();
        assert!(second.objects_compiled.is_empty());
        assert_eq!(
            second.objects_reused,
            BTreeSet::from(["app".to_string(), "lib".to_string(), "other".to_string()])
        );
        assert_eq!(
            second.ir_reused,
            BTreeSet::from(["app".to_string(), "lib".to_string(), "other".to_string()])
        );
        assert!(second.link_reused);
        assert_eq!(second.link_mode, "reused");
        assert!(second.changed_modules.is_empty());
        assert_eq!(
            Command::new(&second_output).status().unwrap().code(),
            Some(1)
        );
    }

    #[test]
    fn private_body_change_reuses_importer_object() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let cache = dir.path().join("module-cache");
        let first_project = Project::load(dir.path()).unwrap();
        let first_check = first_project.check();
        let first_output = dir.path().join("app-first");
        first_project
            .build_checked_cached(&first_check, &first_output, &options(), &cache)
            .unwrap();

        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            fn helper() -> i32 { 2 }
            pub fn base() -> i32 { helper() }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
        let output = first_output.clone();
        let reuse = project
            .build_checked_cached(&check, &output, &options(), &cache)
            .unwrap();
        assert_eq!(reuse.objects_compiled, BTreeSet::from(["lib".to_string()]));
        assert!(reuse.objects_reused.contains("app"));
        assert!(reuse.objects_reused.contains("other"));
        assert!(!reuse.objects_reused.contains("lib"));
        assert_eq!(reuse.changed_modules, BTreeSet::from(["lib".to_string()]));
        assert_eq!(reuse.link_mode, "incremental");
        assert!(!reuse.link_reused);
        assert!(reuse.bundled_modules.contains("app"));
        assert!(reuse.bundled_modules.contains("other"));
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(2));

        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            fn helper() -> i32 { 3 }
            pub fn base() -> i32 { helper() }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
        let reuse = project
            .build_checked_cached(&check, &output, &options(), &cache)
            .unwrap();
        assert_eq!(reuse.link_mode, "incremental");
        assert!(reuse.bundle_reused);
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(3));
    }

    #[test]
    fn exported_layout_change_compiles_importer_object() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib; pub struct P { pub x: i32 } pub fn make() -> P { P { x: 1 } }",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            fn main() -> i32 { let p = make(); p.x }
            "#,
        )
        .unwrap();
        let cache = dir.path().join("module-cache");
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        let first = dir.path().join("app-first");
        project
            .build_checked_cached(&check, &first, &options(), &cache)
            .unwrap();

        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib; pub struct P { pub x: i32, pub y: i32 } pub fn make() -> P { P { x: 1, y: 2 } }",
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
        let output = dir.path().join("app-second");
        let reuse = project
            .build_checked_cached(&check, &output, &options(), &cache)
            .unwrap();
        assert!(reuse.objects_compiled.contains("app"));
        assert!(reuse.objects_compiled.contains("lib"));
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(1));
    }

    #[test]
    fn rejects_orphan_impl_across_modules() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            pub trait Show { fn show(&self) -> i32; }
            pub struct Thing { pub value: i32 }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            impl Show for Thing { fn show(&self) -> i32 { self.value } }
            fn main() -> i32 { 0 }
            "#,
        )
        .unwrap();
        let check = Project::load(dir.path()).unwrap().check();
        assert!(!check.is_ok());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "SAQ1032"),
            "{:?}",
            check.diagnostics
        );
    }

    #[test]
    fn allows_local_trait_for_imported_type_across_modules() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            pub struct Thing { pub value: i32 }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            trait Local { fn local(&self) -> i32; }
            impl Local for Thing { fn local(&self) -> i32 { self.value } }
            fn main() -> i32 { 0 }
            "#,
        )
        .unwrap();
        let check = Project::load(dir.path()).unwrap().check();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
    }

    #[test]
    fn builds_and_runs_cross_module_async_drop() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            pub struct Resource { pub value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            async fn work(resource: Resource) -> i32 {
                await yield_now();
                let _ = resource.value;
                1
            }
            fn main() -> i32 {
                let resource = Resource { value: 40 };
                let task = spawn(work(resource));
                cancel(task);
                0
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app-async-drop");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&result.stdout), "40\n41\n");
    }

    #[test]
    fn builds_and_runs_cross_module_local_async_drop() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            pub struct Resource { pub value: i32 }
            impl Drop for Resource {
                async fn drop(&mut self) {
                    println_i32(self.value);
                    await yield_now();
                    println_i32(self.value + 1);
                }
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            async fn work() -> i32 {
                let resource = Resource { value: 40 };
                await yield_now();
                let _ = resource.value;
                1
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app-local-async-drop");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&result.stdout), "40\n41\n");
    }

    #[test]
    fn builds_and_runs_cross_module_field_and_generic_async_drop() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            pub struct Inner { pub value: i32 }
            impl Drop for Inner {
                async fn drop(&mut self) {
                    println_i32(self.value);
                }
            }
            pub struct Wrapper<T> { pub value: T }
            impl<T> Drop for Wrapper<T> {
                async fn drop(&mut self) {
                    println_i32(7);
                }
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            struct Outer { inner: Inner }
            async fn work() -> i32 {
                let wrapper: Wrapper<i32> = Wrapper { value: 1 };
                let outer = Outer { inner: Inner { value: 40 } };
                await yield_now();
                wrapper.value + outer.inner.value
            }
            fn main() -> i32 {
                let task = spawn(work());
                let _ = await task;
                0
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app-async-drop-glue");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&result.stdout), "40\n7\n");
    }

    #[test]
    fn builds_and_runs_method_bearing_disjoint_impls_in_a_project() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            pub trait Show { fn show(&self) -> i32; }
            pub struct Wrapper<T> { pub value: T }
            impl Show for Wrapper<i32> {
                fn show(&self) -> i32 { self.value }
            }
            impl Show for Wrapper<bool> {
                fn show(&self) -> i32 { if self.value { 2 } else { 0 } }
            }
            pub fn score() -> i32 {
                let number = Wrapper { value: 40 };
                let flag = Wrapper { value: true };
                number.show() + flag.show()
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app;
            import lib;
            fn main() -> i32 { score() }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app-disjoint-impls");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let status = Command::new(&output).status().unwrap();
        assert_eq!(status.code(), Some(42));
    }

    #[test]
    fn persists_thin_lto_index_and_links_imported_objects() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
        let cache = dir.path().join("module-cache");
        let output = dir.path().join("app-indexed");
        let options = CodegenOptions {
            opt_level: OptLevel::O2,
            thin_lto: true,
            ..options()
        };
        let reuse = project
            .build_checked_cached(&check, &output, &options, &cache)
            .unwrap();
        let digest = reuse.thin_lto_index.expect("persisted index");
        let index_path = cache
            .join("thinlto")
            .join(format!("{}.json", digest.to_hex()));
        assert!(index_path.is_file());
        let index = ThinLtoIndex::load(&index_path).unwrap();
        assert_eq!(index.modules.len(), 3);
        assert_eq!(index.digest, digest);
        assert!(index.modules.iter().all(|module| cache
            .join("obj")
            .join(format!("{}.o", module.cache_key.to_hex()))
            .is_file()));

        let imported = dir.path().join("imported");
        std::fs::create_dir_all(&imported).unwrap();
        let mut imported_objects = BTreeMap::new();
        for module in &index.modules {
            let object = cache
                .join("obj")
                .join(format!("{}.o", module.cache_key.to_hex()));
            let destination = imported.join(format!("{}.o", module.object_hash.to_hex()));
            std::fs::copy(&object, &destination).unwrap();
            imported_objects.insert(module.object_hash, destination);
        }
        let imported_output = dir.path().join("app-imported");
        index
            .link_with_objects(
                &imported_objects,
                &imported_output,
                &options,
                &CompilerFingerprint::current().as_string(),
            )
            .unwrap();
        assert_eq!(
            Command::new(&imported_output).status().unwrap().code(),
            Some(1)
        );

        let missing = imported_objects
            .iter()
            .filter(|(hash, _)| **hash != index.modules[0].object_hash)
            .map(|(hash, path)| (*hash, path.clone()))
            .collect::<BTreeMap<_, _>>();
        assert!(index
            .link_with_objects(
                &missing,
                &dir.path().join("app-missing"),
                &options,
                &CompilerFingerprint::current().as_string()
            )
            .is_err());

        let mut tampered = index;
        tampered.modules[0].object_hash = ContentHash::new([9; 32]);
        assert!(tampered.validate().is_err());
    }

    #[test]
    fn builds_thin_lto_project_through_direct_ir_link() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app-thin-direct");
        let options = CodegenOptions {
            opt_level: OptLevel::O2,
            thin_lto: true,
            ..options()
        };
        let checked = project.build(&output, &options).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(1));
    }

    #[test]
    fn builds_thin_lto_objects_and_relinks_changed_modules() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
        let cache = dir.path().join("module-cache");
        let output = dir.path().join("app-thin");
        let options = CodegenOptions {
            opt_level: OptLevel::O2,
            thin_lto: true,
            ..options()
        };
        let first = project
            .build_checked_cached(&check, &output, &options, &cache)
            .unwrap();
        assert_eq!(first.link_mode, "thin-lto");
        assert_eq!(first.changed_modules.len(), 3);
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(1));
        let object_dir = cache.join("obj");
        let objects = std::fs::read_dir(&object_dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect::<Vec<_>>();
        assert_eq!(objects.len(), 3);
        for object in &objects {
            let file = Command::new("file")
                .arg(object)
                .output()
                .expect("file command");
            assert!(
                String::from_utf8_lossy(&file.stdout).contains("LLVM bitcode"),
                "{} is not ThinLTO bitcode",
                object.display()
            );
        }

        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib;
            fn helper() -> i32 { 2 }
            pub fn base() -> i32 { helper() }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        assert!(check.is_ok(), "{:?}", check.diagnostics);
        let second = project
            .build_checked_cached(&check, &output, &options, &cache)
            .unwrap();
        assert_eq!(second.link_mode, "thin-lto");
        assert_eq!(second.changed_modules, BTreeSet::from(["lib".to_string()]));
        assert_eq!(second.objects_compiled, BTreeSet::from(["lib".to_string()]));
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(2));
    }

    #[test]
    fn missing_cached_objects_are_recompiled() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        let cache = dir.path().join("module-cache");
        let output = dir.path().join("app-first");
        project
            .build_checked_cached(&check, &output, &options(), &cache)
            .unwrap();
        std::fs::remove_dir_all(cache.join("obj")).unwrap();

        let second_output = dir.path().join("app-second");
        let reuse = project
            .build_checked_cached(&check, &second_output, &options(), &cache)
            .unwrap();
        assert_eq!(
            reuse.objects_compiled,
            BTreeSet::from(["app".to_string(), "lib".to_string(), "other".to_string()])
        );
        assert_eq!(
            reuse.ir_reused,
            BTreeSet::from(["app".to_string(), "lib".to_string(), "other".to_string()])
        );
        assert!(
            reuse.link_reused,
            "unchanged object identities can reuse the cached executable"
        );
        assert_eq!(
            Command::new(&second_output).status().unwrap().code(),
            Some(1)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn debug_link_cache_copies_dsym_to_each_output() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        let cache = dir.path().join("module-cache");
        let options = CodegenOptions {
            debug_info: true,
            ..options()
        };
        let first = dir.path().join("debug-first");
        project
            .build_checked_cached(&check, &first, &options, &cache)
            .unwrap();
        assert!(dsym_path(&first).is_dir());
        assert!(dsym_path(&first).join("Contents/Resources/DWARF").is_dir());

        let second = dir.path().join("debug-second");
        let reuse = project
            .build_checked_cached(&check, &second, &options, &cache)
            .unwrap();
        assert!(reuse.link_reused);
        assert!(dsym_path(&second).is_dir());
        assert_eq!(Command::new(&second).status().unwrap().code(), Some(1));
    }

    #[test]
    fn missing_cached_link_artifact_rebuilds_the_link() {
        let dir = tempfile::tempdir().unwrap();
        write_three_module_project(dir.path());
        let project = Project::load(dir.path()).unwrap();
        let check = project.check();
        let cache = dir.path().join("module-cache");
        let output = dir.path().join("app");
        project
            .build_checked_cached(&check, &output, &options(), &cache)
            .unwrap();
        std::fs::remove_dir_all(cache.join("links")).unwrap();

        let reuse = project
            .build_checked_cached(&check, &output, &options(), &cache)
            .unwrap();
        assert!(reuse.objects_compiled.is_empty());
        assert!(!reuse.link_reused);
        assert_eq!(reuse.link_mode, "full");
        assert_eq!(Command::new(&output).status().unwrap().code(), Some(1));
    }

    #[test]
    fn builds_and_runs_cross_module_gat_trait_object() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.gat;
            pub trait Factory {
                type Output<T>;
                fn get(&self) -> Self::Output<i32>;
            }
            pub struct IntFactory {}
            impl Factory for IntFactory {
                type Output<T> = T;
                fn get(&self) -> Self::Output<i32> { 42 }
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.gat;
            fn read(value: &dyn Factory<Output<i32> = i32>) -> i32 {
                value.get()
            }
            fn main() -> i32 {
                let factory = IntFactory {};
                read(&factory)
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_generic_impl_dyn_target() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.generic;
            pub trait Show {
                type Item;
                fn get(&self) -> Self::Item;
            }
            pub struct Wrapper<T> { pub value: T }
            impl<T> Show for Wrapper<T> {
                type Item = T;
                fn get(&self) -> Self::Item { self.value }
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.generic;
            fn show_it(value: &dyn Show<Item = i32>) -> i32 {
                value.get()
            }
            fn main() -> i32 {
                let wrapped = Wrapper { value: 42 };
                show_it(&wrapped)
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_dyn_associated_binding() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.assoc;
            pub trait Container {
                type Item;
                fn get(&self) -> Self::Item;
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.assoc;
            struct IntBox { value: i32 }
            impl Container for IntBox {
                type Item = i32;
                fn get(&self) -> Self::Item { self.value }
            }
            fn read(value: &dyn Container<Item = i32>) -> i32 {
                value.get()
            }
            fn main() -> i32 {
                let boxed = IntBox { value: 42 };
                read(&boxed)
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_generic_associated_type() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.gat;
            pub trait Factory {
                type Output<T>;
                fn id(&self) -> i32;
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.gat;
            struct IntFactory {}
            impl Factory for IntFactory {
                type Output<T> = T;
                fn id(&self) -> i32 { 1 }
            }
            fn make() -> IntFactory::Output<i32> { 42 }
            fn main() -> i32 { make() }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_supertrait_upcast() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.traits;
            pub trait Base { fn base(&self) -> i32; }
            pub trait Derived: Base { fn derived(&self) -> i32; }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.traits;
            struct Value { a: i32, b: i32 }
            impl Base for Value { fn base(&self) -> i32 { self.a } }
            impl Derived for Value { fn derived(&self) -> i32 { self.b } }
            fn read(value: &dyn Derived) -> i32 {
                let base: &dyn Base = value;
                base.base() + value.derived()
            }
            fn main() -> i32 {
                let value = Value { a: 40, b: 2 };
                read(&value)
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_network_library_integration() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let hub = broadcast_i32();
                let tx = hub.sender();
                let a = hub.subscribe();
                let b = hub.subscribe();
                tx.send(20);
                tx.send(22);
                tx.close();
                let a1 = bcast_recv(a).await;
                let a2 = bcast_recv(a).await;
                let b1 = bcast_recv(b).await;
                let b2 = bcast_recv(b).await;
                let hub_ok = a1 == 20 && a2 == 22 && b1 == 20 && b2 == 22;
                a.free();
                b.free();
                hub.free();

                let w = watch_i32(1);
                let wtx = w.sender();
                let wr = w.subscribe();
                let w0 = watch_recv(wr).await;
                wtx.send(2);
                let w1 = watch_recv(wr).await;
                let watch_ok = w0 == 1 && w1 == 2;
                wr.free();
                w.free();

                let ch = channel_i32();
                let rx = ch.receiver();
                let ch2 = channel_i32();
                let rx2 = ch2.receiver();
                let tx2 = ch2.sender();
                tx2.send(42);
                let selected = select2_recv_i32(rx, rx2).await;
                let select_ok = selected.is_value() && selected.value == 42;
                ch.free();
                ch2.free();

                let oh = oneshot_i32();
                let otx = oh.sender();
                let orx = oh.receiver();
                otx.send(42);
                let oneshot_value = oneshot_recv(orx).await;
                oh.free();

                let gm = mpsc(0);
                let gtx = gm.sender();
                let grx = gm.receiver();
                gtx.send(42);
                let generic_value = mpsc_generic_recv(grx).await;
                gm.free();

                let gb = broadcast(0);
                let gbtx = gb.sender();
                let gbrx = gb.subscribe();
                gbtx.send(42);
                let generic_bcast = broadcast_generic_recv(gbrx).await;
                gbrx.free();
                gb.free();

                let gw = watch(0);
                let gwtx = gw.sender();
                let gwrx = gw.subscribe();
                gwtx.send(42);
                let generic_watch = watch_generic_recv(gwrx).await;
                gwrx.free();
                gw.free();

                let gmx = mutex(0);
                let gma = spawn(mutex_generic_increment(gmx, 100));
                let gmb = spawn(mutex_generic_increment(gmx, 100));
                let _ = await gma;
                let _ = await gmb;
                let generic_mutex = gmx.get();
                gmx.free();

                let grw = rwlock(0);
                let grwa = spawn(rwlock_generic_increment(grw, 100));
                let grwb = spawn(rwlock_generic_increment(grw, 100));
                let _ = await grwa;
                let _ = await grwb;
                let generic_rwlock = grw.get();
                grw.free();

                let listener = tcp_listen("127.0.0.1", 0);
                let port = listener.port();
                let client = tcp_connect("127.0.0.1", port).await;
                let server = tcp_accept(&listener).await;
                let client_ok = tcp_write_line(&client, "ping").await;
                let line = tcp_read_line(&server).await;
                let line_ok = line.is_line();
                let text_ok = string_eq(line.line, "ping");
                let tcp_line_ok = line_ok && text_ok;
                client.free();
                server.free();
                listener.free();
                let tcp_ok = tcp_line_ok && client_ok;

                let generic_ok = oneshot_value == 42
                    && generic_value == 42
                    && generic_bcast == 42
                    && generic_watch == 42
                    && generic_mutex == 200
                    && generic_rwlock == 200
                    && tcp_ok;
                if hub_ok && watch_ok && select_ok && generic_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_normal_reactor_waits() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn tcp_reader(stream: TcpStream) -> i32 {
                let line = tcp_read_line(&stream).await;
                let line_ok = line.is_line();
                let text_ok = string_eq(line.line, "normal");
                if line_ok && text_ok { 42 } else { 1 }
            }

            async fn mpsc_reader(rx: ReceiverI32) -> i32 {
                mpsc_recv(rx).await
            }

            async fn main() -> i32 {
                let parks_before = io_park_count();
                let listener = tcp_listen("127.0.0.1", 0);
                let port = listener.port();
                let client = tcp_connect("127.0.0.1", port).await;
                let server = tcp_accept(&listener).await;
                let reader = spawn(tcp_reader(server));
                while io_park_count() <= parks_before {
                }
                let written = tcp_write_line(&client, "normal").await;
                var read_value = -1;
                while read_value < 0 {
                    read_value = task_try_result_i32(&reader) as i32;
                }
                listener.free();

                let channel = channel_i32();
                let tx = channel.sender();
                let rx = channel.receiver();
                let receiver = spawn(mpsc_reader(rx));
                while io_park_count() <= parks_before + 1 {
                }
                tx.send(42);
                var channel_value = -1;
                while channel_value < 0 {
                    channel_value = task_try_result_i32(&receiver) as i32;
                }
                channel.free();

                let ok = written
                    && read_value == 42
                    && channel_value == 42
                    && io_park_count() >= parks_before + 2;
                if ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_reactor_timeouts() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn tcp_reader(stream: TcpStream) -> i32 {
                let line = tcp_read_line_timeout(&stream, 1000).await;
                let line_ok = line.is_line();
                let text_ok = string_eq(line.line, "reactor");
                stream.free();
                if line_ok && text_ok { 42 } else { 1 }
            }

            async fn tcp_writer(stream: TcpStream) -> i32 {
                let ok = tcp_write_line(&stream, "reactor").await;
                stream.free();
                if ok { 0 } else { 1 }
            }

            async fn mpsc_reader(rx: ReceiverI32) -> i32 {
                let result = mpsc_recv_timeout(rx, 1000).await;
                if result.is_value() { result.value } else { -1 }
            }

            async fn main() -> i32 {
                let parks_before = io_park_count();
                let wakes_before = io_wake_count();
                let listener = tcp_listen("127.0.0.1", 0);
                let port = listener.port();
                let client = tcp_connect("127.0.0.1", port).await;
                let server = tcp_accept(&listener).await;
                let reader = spawn(tcp_reader(server));
                while io_park_count() <= parks_before {
                }
                let writer = spawn(tcp_writer(client));
                var read_value = -1;
                while read_value < 0 {
                    read_value = task_try_result_i32(&reader) as i32;
                }
                var write_value = -1;
                while write_value < 0 {
                    write_value = task_try_result_i32(&writer) as i32;
                }
                listener.free();

                let channel = channel_i32();
                let tx = channel.sender();
                let rx = channel.receiver();
                let receiver = spawn(mpsc_reader(rx));
                while io_park_count() <= parks_before + 1 {
                }
                tx.send(42);
                var channel_value = -1;
                while channel_value < 0 {
                    channel_value = task_try_result_i32(&receiver) as i32;
                }
                channel.free();

                let ok = read_value == 42
                    && write_value == 0
                    && channel_value == 42
                    && io_park_count() >= parks_before + 2
                    && io_wake_count() >= wakes_before + 2;
                if ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_waker_timer() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn sleeper(flag: MutexI32) -> i32 {
                sleep_ms(20).await;
                flag.set(1);
                0
            }

            fn main() -> i32 {
                let parks_before = timer_park_count();
                let wakes_before = timer_wake_count();
                let flag = mutex_i32(0);
                let task = spawn(sleeper(flag));
                while flag.get() == 0 {
                }
                var value = -1;
                while value < 0 {
                    value = task_try_result_i32(&task) as i32;
                }
                let ok = value == 0
                    && timer_park_count() >= parks_before + 1
                    && timer_wake_count() >= wakes_before + 1;
                flag.free();
                if ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_timer_queue() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let active_before = timer_active_count();
                let created_before = timer_created_count();
                let expired_before = timer_expired_count();
                let timer = timer_after_ms(20);
                let active_ok = timer_active_count() >= active_before + 1;
                let pending_ok = timer.remaining_ns() > 0;
                var ready = false;
                while !ready {
                    ready = timer.is_ready();
                    if !ready {
                        await yield_now();
                    }
                }
                let expired_ok = timer_expired_count() >= expired_before + 1;
                timer.free();
                let active_after = timer_active_count() <= active_before;
                let sleep_before = timer_created_count();
                sleep_ms(2).await;
                let sleep_ok = timer_created_count() >= sleep_before + 1;
                let created_ok = timer_created_count() >= created_before + 2;
                if active_ok && pending_ok && expired_ok && active_after && sleep_ok && created_ok {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_range_for() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                var total = 0;
                for i in 0..4 {
                    sleep_ms(1).await;
                    total = total + i;
                }
                var inclusive = 0;
                for i in 0..=4 {
                    inclusive = inclusive + i;
                }
                var captured = 0;
                for i in 0..3 {
                    let task = spawn(async {
                        i + 1
                    });
                    var value = -1;
                    while value < 0 {
                        value = task_try_result_i32(&task) as i32;
                    }
                    captured = captured + value;
                }
                if total == 6 && inclusive == 10 && captured == 6 {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_async_return() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn choose(flag: bool) -> i32 {
                if flag {
                    sleep_ms(1).await;
                    return 40;
                }
                for i in 0..10 {
                    sleep_ms(1).await;
                    if i == 2 {
                        return 2;
                    }
                }
                1
            }

            async fn main() -> i32 {
                let first = choose(true).await;
                let second = choose(false).await;
                let task = spawn(async {
                    sleep_ms(1).await;
                    if 1 == 1 {
                        return 21;
                    }
                    0
                });
                var third = -1;
                while third < 0 {
                    third = task_try_result_i32(&task) as i32;
                }
                if first == 40 && second == 2 && third == 21 {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_async_block_capture() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let base = 40;
                let text = "hello";
                let task = spawn(async {
                    sleep_ms(1).await;
                    let ok = string_eq(text, "hello");
                    if ok { base + 2 } else { 1 }
                });
                var value = -1;
                while value < 0 {
                    value = task_try_result_i32(&task) as i32;
                }
                var total = 1;
                let adder = spawn(async {
                    total = total + 41;
                    total
                });
                var sum = -1;
                while sum < 0 {
                    sum = task_try_result_i32(&adder) as i32;
                }
                if value == 42 && sum == 42 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_pinned_future() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct Delayed {
                value: i32,
                polls: i32,
            }

            impl Future for Delayed {
                type Output = i32;

                fn poll(&mut self, cx: &mut Context) -> Poll<i32> {
                    self.polls = self.polls + 1;
                    if self.polls < 3 {
                        cx.waker.wake();
                        return Poll::Pending;
                    }
                    Poll::Ready(self.value)
                }
            }

            async fn main() -> i32 {
                let mut pinned = pin_future(Delayed { value: 42, polls: 0 });
                let waker = waker_current();
                var cx = Context { waker };
                var pending = 0;
                var value = -1;
                while value < 0 {
                    match pin_as_mut(&mut pinned).poll(&mut cx) {
                        Poll::Ready(result) => {
                            value = result;
                        },
                        Poll::Pending => {
                            pending = pending + 1;
                            await task_park();
                        },
                    }
                }
                if value == 42 && pending == 2 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_waker_future() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct WakerFuture {
                flag: MutexI32,
                waker: Waker,
                polls: i32,
            }

            impl Future for WakerFuture {
                type Output = i32;

                fn poll(&mut self, cx: &mut Context) -> Poll<i32> {
                    self.polls = self.polls + 1;
                    if self.flag.get() == 1 {
                        return Poll::Ready(42);
                    }
                    if !self.waker.is_valid() {
                        self.waker = cx.waker.clone();
                        let waker = self.waker.clone();
                        let flag = self.flag;
                        let _task = spawn(async {
                            sleep_ms(5).await;
                            flag.set(1);
                            waker.wake();
                        });
                    }
                    Poll::Pending
                }
            }

            async fn waker_task(future_value: WakerFuture) -> i32 {
                future_value.await
            }

            fn main() -> i32 {
                let parks_before = task_park_count();
                let wakes_before = task_wake_count();
                let flag = mutex_i32(0);
                let future_value = WakerFuture { flag, waker: empty_waker(), polls: 0 };
                let task = spawn(waker_task(future_value));
                var value = -1;
                while value < 0 {
                    value = task_try_result_i32(&task) as i32;
                }
                let ok = value == 42
                    && task_park_count() >= parks_before + 1
                    && task_wake_count() >= wakes_before + 1;
                flag.free();
                if ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_user_future_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct Delayed {
                value: i32,
                polls: i32,
            }

            impl Future for Delayed {
                type Output = i32;

                fn poll(&mut self, cx: &mut Context) -> Poll<i32> {
                    self.polls = self.polls + 1;
                    if self.polls < 3 {
                        cx.waker.wake();
                        return Poll::Pending;
                    }
                    Poll::Ready(self.value)
                }
            }

            struct Never {
                polls: i32,
            }

            impl Future for Never {
                type Output = i32;

                fn poll(&mut self, _cx: &mut Context) -> Poll<i32> {
                    self.polls = self.polls + 1;
                    Poll::Pending
                }
            }

            async fn main() -> i32 {
                var out = 0;
                let delayed = Delayed { value: 42, polls: 0 };
                let completed = timeout_any_future(delayed, 100, &mut out).await;
                var never_out = 7;
                let never = Never { polls: 0 };
                let expired = timeout_any_future(never, 5, &mut never_out).await;
                if completed && out == 42 && !expired && never_out == 7 {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_user_future() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct Delayed {
                value: i32,
                polls: i32,
            }

            impl Future for Delayed {
                type Output = i32;

                fn poll(&mut self, cx: &mut Context) -> Poll<i32> {
                    self.polls = self.polls + 1;
                    if self.polls < 3 {
                        cx.waker.wake();
                        return Poll::Pending;
                    }
                    Poll::Ready(self.value)
                }
            }

            async fn main() -> i32 {
                let delayed = Delayed { value: 40, polls: 0 };
                let value = delayed.await + 2;
                if value == 42 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_async_block_future() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let _ = remove_file("/tmp/saqima-network-driver-async-block.txt");
                let completed = future(spawn(async {
                    sleep_ms(1).await;
                    let file = open_file("/tmp/saqima-network-driver-async-block.txt", "w");
                    let _ = file.try_write_line("done");
                    file.free();
                }));
                let ok_completed = timeout_future_unit(completed, 100).await;
                let complete_file = file_exists("/tmp/saqima-network-driver-async-block.txt");

                let _ = remove_file("/tmp/saqima-network-driver-async-block-cancel.txt");
                let canceled = future(spawn(async {
                    sleep_ms(100).await;
                    let file = open_file("/tmp/saqima-network-driver-async-block-cancel.txt", "w");
                    let _ = file.try_write_line("late");
                    file.free();
                }));
                let completed_after_timeout = timeout_future_unit(canceled, 5).await;
                let cancel_file = file_exists("/tmp/saqima-network-driver-async-block-cancel.txt");
                let _ = remove_file("/tmp/saqima-network-driver-async-block.txt");
                let _ = remove_file("/tmp/saqima-network-driver-async-block-cancel.txt");
                if ok_completed && complete_file && !completed_after_timeout && !cancel_file {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_future_handle() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn fast() -> i32 {
                sleep_ms(1).await;
                42
            }

            async fn slow() -> i32 {
                sleep_ms(50).await;
                42
            }

            async fn main() -> i32 {
                let joined = future(spawn(fast()));
                let value = join_future(joined).await;
                var out = 0;
                let timed = timeout_future(future(spawn(slow())), 5, &mut out).await;
                if value == 42 && !timed { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_generic_select_branch_binding() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn fast_msg() -> Msg {
                Msg { a: 20, b: 22 }
            }

            async fn slow_msg() -> Msg {
                sleep_ms(30).await;
                Msg { a: 1, b: 1 }
            }

            async fn main() -> i32 {
                var msg = Msg { a: 0, b: 0 };
                select!(
                    join_handle(spawn(fast_msg())) => |value| {
                        msg = value;
                    },
                    join_handle(spawn(slow_msg())) => |value| {
                        msg = value;
                    },
                    &mut msg
                );
                if msg.a + msg.b == 42 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_noncopy_select() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn text_task(text: String, ms: i32) -> String {
                sleep_ms(ms).await;
                text
            }

            struct TextFuture {
                text: String,
                ready: bool,
            }

            impl Future for TextFuture {
                type Output = String;

                fn poll(&mut self, _cx: &mut Context) -> Poll<String> {
                    if !self.ready {
                        return Poll::Pending;
                    }
                    Poll::Ready(self.text)
                }
            }

            async fn main() -> i32 {
                var direct = "none";
                select!(
                    join_handle(spawn(text_task("fast", 0))) => |value| {
                        direct = value;
                    },
                    join_handle(spawn(text_task("late", 50))) => |value| {
                        direct = value;
                    },
                    &mut direct
                );
                let direct_ok = string_eq(direct, "fast");

                var user = "none";
                select!(
                    future_task(TextFuture { text: "user-fast", ready: true }) => |value| {
                        user = value;
                    },
                    future_task(TextFuture { text: "user-late", ready: false }) => |value| {
                        user = value;
                    },
                    &mut user
                );
                let user_ok = string_eq(user, "user-fast");

                if direct_ok && user_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_interval() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let start = monotonic_now_ns();
                var ticks = interval(2);
                let first = ticks.tick().await;
                let second = ticks.tick().await;
                let third = ticks.tick().await;
                let elapsed = monotonic_now_ns() - start;

                var delayed = interval_at(10, 5);
                let delayed_first = delayed.tick().await;

                if first == 1 && second == 2 && third == 3
                    && ticks.tick_count() == 3
                    && elapsed >= 3000000
                    && delayed_first == 1
                {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_stream_poll_combinators() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct AppRange {
                current: i32,
                end: i32,
            }

            impl AsyncIterator for AppRange {
                type Item = i32;

                async fn next(&mut self) -> AsyncNext<i32> {
                    if self.current >= self.end {
                        return AsyncNext::Done;
                    }
                    self.current = self.current + 1;
                    AsyncNext::Item(self.current)
                }

                fn poll_next(&mut self, _cx: &mut Context) -> PollNext<i32> {
                    if self.current >= self.end {
                        return PollNext::Done;
                    }
                    self.current = self.current + 1;
                    PollNext::Item(self.current)
                }
            }

            struct AppWakerRange {
                current: i32,
                end: i32,
                flag: MutexI32,
                waker: Waker,
                started: bool,
            }

            impl AsyncIterator for AppWakerRange {
                type Item = i32;

                async fn next(&mut self) -> AsyncNext<i32> {
                    stream_next(self).await
                }

                fn poll_next(&mut self, cx: &mut Context) -> PollNext<i32> {
                    if self.current >= self.end {
                        return PollNext::Done;
                    }
                    if !self.started {
                        self.started = true;
                        self.waker = cx.waker.clone();
                        let waker = self.waker.clone();
                        let flag = self.flag;
                        let _task = spawn(async {
                            sleep_ms(1).await;
                            flag.set(1);
                            waker.wake();
                        });
                        return PollNext::Pending;
                    }
                    if self.flag.get() == 0 {
                        return PollNext::Pending;
                    }
                    self.current = self.current + 1;
                    PollNext::Item(self.current)
                }
            }

            fn driver_double(value: i32) -> i32 {
                value * 2
            }

            fn driver_keep(value: i32) -> FilterStep<i32> {
                if value > 5 {
                    return FilterStep::Keep(value);
                }
                FilterStep::Skip
            }

            async fn main() -> i32 {
                var mapped_range = AppRange { current: 0, end: 5 };
                let mapped = stream_map_next(&mut mapped_range, driver_double).await;
                let mapped_ok = match mapped {
                    AsyncNext::Item(2) => true,
                    _ => false,
                };

                var filtered_range = AppRange { current: 0, end: 6 };
                var filtered = 0;
                loop {
                    match stream_filter_next(&mut filtered_range, driver_keep).await {
                        AsyncNext::Item(value) => { filtered = value; break; },
                        AsyncNext::Done => { break; },
                    }
                }

                var taken_range = AppRange { current: 0, end: 5 };
                var remaining = 2;
                let first = stream_take_next(&mut taken_range, &mut remaining).await;
                let second = stream_take_next(&mut taken_range, &mut remaining).await;
                let third = stream_take_next(&mut taken_range, &mut remaining).await;
                let take_ok = match first { AsyncNext::Item(1) => true, _ => false }
                    && match second { AsyncNext::Item(2) => true, _ => false }
                    && match third { AsyncNext::Done => true, _ => false };

                let waker = waker_current();
                var cx = Context { waker };
                var polled_range = AppRange { current: 0, end: 2 };
                let polled = stream_poll_map(&mut polled_range, &mut cx, driver_double);
                let poll_ok = match polled { PollNext::Item(2) => true, _ => false };

                let flag = mutex_i32(0);
                var waker_range = AppWakerRange {
                    current: 0,
                    end: 3,
                    flag,
                    waker: empty_waker(),
                    started: false,
                };
                var waker_sum = 0;
                loop {
                    match stream_next(&mut waker_range).await {
                        AsyncNext::Item(value) => { waker_sum = waker_sum + value; },
                        AsyncNext::Done => { break; },
                    }
                }
                flag.free();

                if mapped_ok && filtered == 6 && take_ok && poll_ok && waker_sum == 6 {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_spawn_blocking_task_local() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn local_worker(local: TaskLocalI32, value: i32) -> i32 {
                local.set(value);
                sleep_ms(1).await;
                local.get(-1)
            }

            async fn main() -> i32 {
                let mut builder = RuntimeBuilder::new();
                let workers_ok = builder.worker_threads(1);
                let blocking_ok = builder.blocking_threads(2);
                let _rt = builder.build();
                let pool_ok = blocking_workers() == 2;
                let main_thread = current_thread_id();
                let blocking = spawn_blocking(|| -> i32 {
                    if current_thread_id() != main_thread { 1 } else { 0 }
                });
                let thread_ok = blocking.join().await == 1;

                let local = task_local_i32();
                let first = spawn(local_worker(local, 20));
                let second = spawn(local_worker(local, 22));
                var a = -1;
                while a < 0 { a = task_try_result_i32(&first) as i32; }
                var b = -1;
                while b < 0 { b = task_try_result_i32(&second) as i32; }

                let text = task_local_string();
                text.set("driver");
                sleep_ms(1).await;
                let text_ok = string_eq(text.get("none"), "driver");

                if workers_ok && blocking_ok && pool_ok && thread_ok
                    && a == 20 && b == 22 && text_ok
                {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_block_on_future() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct TextFuture {
                text: String,
                ready: bool,
            }

            impl Future for TextFuture {
                type Output = String;

                fn poll(&mut self, _cx: &mut Context) -> Poll<String> {
                    if !self.ready {
                        return Poll::Pending;
                    }
                    Poll::Ready(self.text)
                }
            }

            async fn delayed(value: i32) -> i32 {
                sleep_ticks(1).await;
                value
            }

            fn main() -> i32 {
                let a = block_on(TextFuture { text: "a", ready: true });
                let b = block_on_future(TextFuture { text: "b", ready: true });
                let rt = Runtime::new();
                let c = rt.block_on(TextFuture { text: "c", ready: true });
                let d = rt.block_on_future(TextFuture { text: "d", ready: true });
                let e = block_on(delayed(40));
                if string_eq(a, "a")
                    && string_eq(b, "b")
                    && string_eq(c, "c")
                    && string_eq(d, "d")
                    && e == 40
                {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_async_iterator() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct AppAsyncRange {
                current: i32,
                end: i32,
            }

            impl AsyncIterator for AppAsyncRange {
                type Item = i32;

                async fn next(&mut self) -> AsyncNext<i32> {
                    if self.current >= self.end {
                        return AsyncNext::Done;
                    }
                    sleep_ms(1).await;
                    self.current = self.current + 1;
                    AsyncNext::Item(self.current)
                }

                fn poll_next(&mut self, _cx: &mut Context) -> PollNext<i32> {
                    if self.current >= self.end {
                        return PollNext::Done;
                    }
                    self.current = self.current + 1;
                    PollNext::Item(self.current)
                }
            }

            async fn main() -> i32 {
                var stream_sum = 0;
                var range = AppAsyncRange { current: 0, end: 6 };
                for value in range {
                    if value == 2 { continue; }
                    if value == 5 { break; }
                    stream_sum = stream_sum + value;
                }

                var manual_sum = 0;
                var manual = AppAsyncRange { current: 0, end: 3 };
                var done = false;
                while !done {
                    match manual.next().await {
                        AsyncNext::Item(value) => {
                            manual_sum = manual_sum + value;
                        },
                        AsyncNext::Done => {
                            done = true;
                        },
                    }
                }

                let task = spawn(async {
                    var sum = 0;
                    var nested = AppAsyncRange { current: 0, end: 4 };
                    for value in nested {
                        sum = sum + value;
                    }
                    sum
                });
                var task_sum = -1;
                while task_sum < 0 {
                    task_sum = task_try_result_i32(&task) as i32;
                }

                if stream_sum == 8 && manual_sum == 6 && task_sum == 10 {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_runtime_builder_block_on() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn pick(value: i32) -> i32 {
                sleep_ticks(1).await;
                value
            }

            async fn text_value() -> String {
                sleep_ticks(1).await;
                "hello"
            }

            fn main() -> i32 {
                let mut builder = RuntimeBuilder::new();
                let configured = builder.worker_threads(2);
                let rt = builder.build();
                let from_method = rt.block_on(spawn(pick(40)));
                let from_free = block_on(spawn(pick(2)));
                let text = block_on(spawn(text_value()));
                let text_ok = string_eq(text, "hello");
                let rt2 = Runtime::new();
                if configured
                    && rt.workers() == 2
                    && rt2.workers() == 2
                    && from_method + from_free == 42
                    && text_ok
                {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_select_custom_drop() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct Payload {
                value: i32,
                path: String,
            }

            impl Drop for Payload {
                fn drop(&mut self) {
                    if self.value != 0 {
                        let file = open_file(self.path, "a");
                        let _ = file.try_write_line("dropped");
                        file.free();
                    }
                }
            }

            struct PayloadFuture {
                payload: Payload,
                out_value: i32,
                polls: i32,
            }

            impl Future for PayloadFuture {
                type Output = Payload;

                fn poll(&mut self, cx: &mut Context) -> Poll<Payload> {
                    self.polls = self.polls + 1;
                    if self.polls < 2 {
                        cx.waker.wake();
                        return Poll::Pending;
                    }
                    Poll::Ready(Payload {
                        value: self.out_value,
                        path: "/tmp/saqima-driver-select-drop-future.txt",
                    })
                }
            }

            fn count_lines(path: String) -> i32 {
                let file = open_file(path, "r");
                if !file.is_valid() { return 0; }
                var count = 0;
                var done = false;
                while !done {
                    let line = file.try_read_line();
                    if line.is_line() { count = count + 1; } else { done = true; }
                }
                file.free();
                count
            }

            async fn main() -> i32 {
                let _ = remove_file("/tmp/saqima-driver-select-drop-direct.txt");
                var direct = Payload { value: 0, path: "/tmp/saqima-driver-select-drop-direct.txt" };
                select!(
                    join_handle(spawn(async {
                        Payload { value: 1, path: "/tmp/saqima-driver-select-drop-direct.txt" }
                    })) => |value| {
                        direct = value;
                    },
                    &mut direct
                );
                direct = Payload { value: 0, path: "/tmp/saqima-driver-select-drop-direct.txt" };
                let direct_drops = count_lines("/tmp/saqima-driver-select-drop-direct.txt");

                let _ = remove_file("/tmp/saqima-driver-select-drop-future.txt");
                var user = Payload { value: 0, path: "/tmp/saqima-driver-select-drop-future.txt" };
                select!(
                    future_task(PayloadFuture {
                        payload: Payload { value: 2, path: "/tmp/saqima-driver-select-drop-future.txt" },
                        out_value: 1,
                        polls: 0,
                    }) => |value| {
                        user = value;
                    },
                    &mut user
                );
                user = Payload { value: 0, path: "/tmp/saqima-driver-select-drop-future.txt" };
                let user_drops = count_lines("/tmp/saqima-driver-select-drop-future.txt");

                if direct_drops == 1 && user_drops == 2 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_select_branch_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn fast() -> i32 {
                1
            }

            async fn slow() -> i32 {
                sleep_ms(30).await;
                2
            }

            async fn main() -> i32 {
                let flag = mutex_i32(0);
                select!(
                    join_handle(spawn(fast())) => {
                        flag.set(1);
                    },
                    join_handle(spawn(slow())) => {
                        flag.set(2);
                    }
                );
                let ok = flag.get() == 1;
                flag.free();
                if ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_pty_resize_group_signal() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn read_line_retry(child: &Child) -> ProcessLine !{Process} {
                var line = ProcessLine { status: 0, line: "" };
                var attempts = 0;
                while line.status == 0 && attempts < 1000 {
                    line = child.try_read_line();
                    if line.status == 0 {
                        sleep_ms(1).await;
                    }
                    attempts = attempts + 1;
                }
                line
            }

            async fn main() -> i32 !{Process} {
                let child = spawn_process_pty_argv("/bin/sh", "-c
sleep 0.1; stty size", "", "");
                let set_ok = process_pty_resize(&child, 30, 100);
                let size = process_pty_size(&child);
                let size_ok = size.is_valid() && size.rows == 30 && size.cols == 100;
                let line = read_line_retry(&child).await;
                let line_ok = line.is_line();
                let text_ok = string_eq(line.line, "30 100");
                let _ = child.wait_timeout(1000).await;
                child.free();

                let group = spawn_process_argv("/bin/sh", "-c
trap 'echo shell-term' TERM; sleep 30; echo code=$?", "", "");
                sleep_ms(100).await;
                let sent = process_send_signal_group(&group, 15);
                let first = read_line_retry(&group).await;
                let first_line_ok = first.is_line();
                let first_ok = first_line_ok && string_eq(first.line, "shell-term");
                let second = read_line_retry(&group).await;
                let second_line_ok = second.is_line();
                let second_ok = second_line_ok && string_eq(second.line, "code=143");
                let status = group.wait_timeout(1000).await;
                let exited_ok = status.is_exited() && status.status == 0;
                let _ = group.kill();
                group.free();

                if set_ok && size_ok && line_ok && text_ok && sent
                    && first_ok && second_ok && exited_ok
                {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_process_pty_signal() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 !{Process} {
                let child = spawn_process_pty("/bin/cat", "");
                let pty_ok = child.is_valid() && child.is_pty();
                let sent = process_write_line(&child, "driver-pty").await;
                let line = process_read_line(&child).await;
                let line_ok = line.is_line();
                let text_ok = string_eq(line.line, "driver-pty");
                let pty_status = process_signal_and_wait(&child, 15, 1000).await;
                let pty_signal_ok = pty_status.is_signaled() && pty_status.signal == 15;
                child.free();

                let sleeper = spawn_process("/bin/sleep", "30");
                let send_ok = process_send_signal(&sleeper, 15);
                let sleep_status = process_wait_timeout(&sleeper, 1000).await;
                let wait_ok = sleep_status.is_signaled() && sleep_status.signal == 15;
                sleeper.free();

                if pty_ok && sent && line_ok && text_ok && pty_signal_ok && send_ok && wait_ok {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_process_reactor() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn stdout_reader(child: Child) -> i32 !{Process} {
                let line = process_read_line(&child).await;
                let line_ok = line.is_line();
                let text_ok = string_eq(line.line, "process");
                if line_ok && text_ok { 42 } else { 1 }
            }

            async fn stderr_reader(child: Child) -> i32 !{Process} {
                let line = process_read_stderr_line(&child).await;
                let line_ok = line.is_line();
                let text_ok = string_eq(line.line, "process-error");
                if line_ok && text_ok { 42 } else { 1 }
            }

            async fn main() -> i32 !{Process} {
                let before = io_park_count();
                let out_child = spawn_process_argv("/bin/sh", "-c
sleep 0.05; printf process", "", "");
                let out_task = spawn(stdout_reader(out_child));
                var out_value = -1;
                while out_value < 0 {
                    out_value = task_try_result_i32(&out_task) as i32;
                }

                let err_child = spawn_process_argv("/bin/sh", "-c
sleep 0.05; printf process-error >&2", "", "");
                let err_task = spawn(stderr_reader(err_child));
                var err_value = -1;
                while err_value < 0 {
                    err_value = task_try_result_i32(&err_task) as i32;
                }

                if out_value == 42 && err_value == 42 && io_park_count() >= before + 2 {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_file_process_byte_io() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 !{Process} {
                let _ = remove_file("/tmp/saqima-network-driver-fs-bytes.bin");
                let writer = open_file("/tmp/saqima-network-driver-fs-bytes.bin", "w");
                let payload = byte_buf(4);
                let built = payload.push(0) && payload.push(1) && payload.push(254) && payload.push(255);
                let file_written = write_file_bytes(&writer, &payload);
                writer.free();
                let reader = open_file("/tmp/saqima-network-driver-fs-bytes.bin", "r");
                let file_in = byte_buf(8);
                let file_len = read_file_bytes(&reader, &file_in);
                let file_bytes = file_in.get(0) == 0 && file_in.get(1) == 1 && file_in.get(2) == 254 && file_in.get(3) == 255;
                let file_eof = read_file_bytes(&reader, &file_in) == 0;
                reader.free();
                let _ = remove_file("/tmp/saqima-network-driver-fs-bytes.bin");

                let child = spawn_process("/bin/cat", "");
                let process_written = process_write_bytes(&child, &payload);
                child.close_stdin();
                let process_in = byte_buf(8);
                let process_len = process_read_bytes(&child, &process_in);
                let process_bytes = process_in.get(0) == 0 && process_in.get(1) == 1 && process_in.get(2) == 254 && process_in.get(3) == 255;
                let process_eof = process_read_bytes(&child, &process_in) == 0;
                let process_status = process_wait(&child).await;
                child.free();

                let err_child = spawn_process("/bin/cat", "/tmp/saqima-network-driver-missing-file");
                let stderr_buf = byte_buf(256);
                let stderr_len = process_read_stderr_bytes(&err_child, &stderr_buf);
                let stderr_ok = stderr_len > 0 && stderr_buf.get(0) != -1;
                stderr_buf.free();
                err_child.free();

                payload.free();
                file_in.free();
                process_in.free();
                let file_ok = built && file_written && file_len == 4 && file_bytes && file_eof;
                let process_ok = process_written && process_len == 4 && process_bytes && process_eof && process_status == 0;
                if file_ok && process_ok && stderr_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_byte_io() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let listener = tcp_listen("127.0.0.1", 0);
                let port = listener.port();
                let client = tcp_connect("127.0.0.1", port).await;
                let server = tcp_accept(&listener).await;
                let outbound = byte_buf_from_string("hello");
                let tcp_sent = tcp_write_bytes(&client, &outbound);
                let tcp_closed = tcp_shutdown_write(&client);
                let inbound = byte_buf(16);
                let tcp_len = tcp_read_bytes(&server, &inbound);
                let tcp_text = inbound.get(0) == 104 && inbound.get(4) == 111;
                let tcp_eof = tcp_read_bytes(&server, &inbound) == 0;
                let reply = byte_buf(2);
                let pushed = reply.push(7) && reply.push(255);
                let reply_sent = tcp_write_bytes(&server, &reply);
                let reply_in = byte_buf(2);
                let reply_len = tcp_read_bytes(&client, &reply_in);
                let reply_ok = reply_in.get(0) == 7 && reply_in.get(1) == 255;
                outbound.free();
                inbound.free();
                reply.free();
                reply_in.free();
                client.free();
                server.free();
                listener.free();

                let a = udp_bind("127.0.0.1", 0);
                let b = udp_bind("127.0.0.1", 0);
                let b_port = b.port();
                let datagram = byte_buf_from_string("udp-bytes");
                let udp_sent = udp_send_bytes(&a, "127.0.0.1", b_port, &datagram);
                let datagram_in = byte_buf(16);
                let udp_len = udp_recv_bytes(&b, &datagram_in);
                let udp_text = datagram_in.get(0) == 117 && datagram_in.get(8) == 115;
                datagram.free();
                datagram_in.free();
                a.free();
                b.free();

                let _ = remove_file("/tmp/saqima-network-driver-bytes.sock");
                let unix_listener = unix_listen("/tmp/saqima-network-driver-bytes.sock");
                let unix_client = unix_connect("/tmp/saqima-network-driver-bytes.sock").await;
                let unix_server = unix_accept(&unix_listener).await;
                let unix_out = byte_buf_from_string("unix");
                let unix_sent = unix_write_bytes(&unix_client, &unix_out);
                let unix_closed = unix_shutdown_write(&unix_client);
                let unix_in = byte_buf(8);
                let unix_len = unix_read_bytes(&unix_server, &unix_in);
                let unix_text = unix_in.get(0) == 117 && unix_in.get(3) == 120;
                let unix_eof = unix_read_bytes(&unix_server, &unix_in) == 0;
                unix_out.free();
                unix_in.free();
                unix_client.free();
                unix_server.free();
                unix_listener.free();
                let _ = remove_file("/tmp/saqima-network-driver-bytes.sock");

                let tcp_ok = tcp_sent && tcp_closed && tcp_len == 5 && tcp_text && tcp_eof;
                let reply_ok = pushed && reply_sent && reply_len == 2 && reply_ok;
                let udp_ok = udp_sent && udp_len == 9 && udp_text;
                let unix_ok = unix_sent && unix_closed && unix_len == 4 && unix_text && unix_eof;
                if tcp_ok && reply_ok && udp_ok && unix_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_udp_unix_timeouts() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let a = udp_bind("127.0.0.1", 0);
                let b = udp_bind("127.0.0.1", 0);
                let b_port = b.port();
                let empty = udp_recv_from_timeout(&b, 5).await;
                let udp_timed = empty.is_timeout();
                let udp_sent = udp_send_to_timeout(&a, "127.0.0.1", b_port, "ping", 1000).await == 1;
                let request = udp_recv_from_timeout(&b, 1000).await;
                let request_ok = request.is_packet();
                let request_text = string_eq(request.line, "ping");
                a.free();
                b.free();

                let _ = remove_file("/tmp/saqima-network-driver-unix-timeout.sock");
                let listener = unix_listen("/tmp/saqima-network-driver-unix-timeout.sock");
                let client = unix_connect_timeout("/tmp/saqima-network-driver-unix-timeout.sock", 1000).await;
                let server = unix_accept(&listener).await;
                let unix_connected = client.is_valid() && server.is_valid();
                let unix_timed = unix_read_line_timeout(&server, 5).await;
                let read_timed = unix_timed.is_timeout();
                let sent = unix_write_line(&client, "hello").await;
                let line = unix_read_line_timeout(&server, 1000).await;
                let line_kind_ok = line.is_line();
                let line_text_ok = string_eq(line.line, "hello");
                let line_ok = line_kind_ok && line_text_ok;
                client.free();
                server.free();
                listener.free();
                let _ = remove_file("/tmp/saqima-network-driver-unix-timeout.sock");

                let _ = remove_file("/tmp/saqima-network-driver-unix-sink.sock");
                let sink_listener = unix_listen("/tmp/saqima-network-driver-unix-sink.sock");
                let sink_client = unix_connect_timeout("/tmp/saqima-network-driver-unix-sink.sock", 1000).await;
                let sink_server = unix_accept(&sink_listener).await;
                var write_timed_out = false;
                var i = 0;
                while !write_timed_out && i < 16384 {
                    let status = unix_write_line_timeout(&sink_client, "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx", 1);
                    if status == 0 {
                        write_timed_out = true;
                    }
                    i = i + 1;
                }
                sink_client.free();
                sink_server.free();
                sink_listener.free();
                let _ = remove_file("/tmp/saqima-network-driver-unix-sink.sock");

                let udp_ok = udp_timed && udp_sent && request_ok && request_text;
                let unix_ok = unix_connected && read_timed && sent && line_ok;
                if udp_ok && unix_ok && write_timed_out {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_tcp_timeouts() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let listener = tcp_listen("127.0.0.1", 0);
                let port = listener.port();
                let client = tcp_connect_timeout("127.0.0.1", port, 1000).await;
                let server = tcp_accept(&listener).await;
                let connected = client.is_valid() && server.is_valid();
                let timed = tcp_read_line_timeout(&server, 5).await;
                let timed_ok = timed.is_timeout();
                let sent = tcp_write_line(&client, "hello").await;
                let line = tcp_read_line_timeout(&server, 1000).await;
                let line_kind_ok = line.is_line();
                let line_text_ok = string_eq(line.line, "hello");
                let line_ok = line_kind_ok && line_text_ok;
                client.free();
                server.free();
                listener.free();

                let sink_listener = tcp_listen("127.0.0.1", 0);
                let sink_port = sink_listener.port();
                let sink_client = tcp_connect_timeout("127.0.0.1", sink_port, 1000).await;
                let sink_server = tcp_accept(&sink_listener).await;
                var write_timed_out = false;
                var i = 0;
                while !write_timed_out && i < 4096 {
                    let status = tcp_write_line_timeout(&sink_client, "xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx", 1);
                    if status == 0 {
                        write_timed_out = true;
                    }
                    i = i + 1;
                }
                sink_client.free();
                sink_server.free();
                sink_listener.free();

                if connected && timed_ok && sent && line_ok && write_timed_out {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_scope_branches() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn branch_work() -> i32 {
                var sum = 0;
                if 1 == 1 {
                    await yield_now();
                    sum = sum + 1;
                }
                match 7 {
                    7 => {
                        await yield_now();
                        sum = sum + 2;
                    },
                    _ => {
                        sum = sum + 100;
                    },
                }
                for x in [1, 2, 3] {
                    await yield_now();
                    sum = sum + x;
                }
                sum
            }

            async fn branch_child(flag: MutexI32, rx: ReceiverI32) {
                flag.set(1);
                let _ = mpsc_recv(rx).await;
                flag.set(2);
            }

            async fn branch_parent(ready: MutexI32, flag: MutexI32, rx: ReceiverI32) -> i32 {
                scope {
                    let _task = spawn(branch_child(flag, rx));
                    ready.set(1);
                    for x in [1, 2, 3] {
                        await yield_now();
                    }
                    0
                }
            }

            fn main() -> i32 {
                let work = spawn(branch_work());
                var value = -1;
                while value < 0 {
                    value = task_try_result_i32(&work) as i32;
                }
                let branch_ok = value == 9;

                let ready = mutex_i32(0);
                let flag = mutex_i32(0);
                let channel = channel_i32();
                let rx = channel.receiver();
                let parent = spawn(branch_parent(ready, flag, rx));
                while ready.get() == 0 {
                }
                while flag.get() == 0 {
                }
                cancel(parent);
                let cancel_ok = flag.get() == 1;
                flag.free();
                ready.free();
                channel.free();
                if branch_ok && cancel_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_scope_await_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn child(flag: MutexI32) {
                flag.set(1);
                var i = 0;
                while i < 1000 {
                    await yield_now();
                    i = i + 1;
                }
                flag.set(2);
            }

            async fn parent(ready: MutexI32, flag: MutexI32) -> i32 {
                scope {
                    let _task = spawn(child(flag));
                    ready.set(1);
                    await yield_now();
                    0
                }
            }

            fn main() -> i32 {
                let ready = mutex_i32(0);
                let flag = mutex_i32(0);
                let task = spawn(parent(ready, flag));
                while ready.get() == 0 {
                }
                while flag.get() == 0 {
                }
                cancel(task);
                let ok = flag.get() == 1;
                flag.free();
                ready.free();
                if ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_scope_join() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn increment(m: MutexI32) {
                mutex_increment(m, 40).await;
            }

            async fn parent(m: MutexI32) -> i32 {
                scope {
                    let task = spawn(increment(m));
                    await yield_now();
                    0
                }
            }

            fn main() -> i32 {
                let m = mutex_i32(0);
                let task = spawn(parent(m));
                var value = -1;
                while value < 0 {
                    value = task_try_result_i32(&task) as i32;
                }
                let ok = value == 0 && m.get() == 40;
                m.free();
                if ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_scope_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn spin(flag: MutexI32) {
                flag.set(1);
                var i = 0;
                while i < 1000000 {
                    await yield_now();
                    i = i + 1;
                }
            }

            async fn parent(flag: MutexI32) -> i32 {
                scope {
                    let task = spawn(spin(flag));
                    0
                }
            }

            fn main() -> i32 {
                let flag = mutex_i32(0);
                let task = spawn(parent(flag));
                while flag.get() == 0 {
                }
                cancel(task);
                let ok = flag.get() == 1;
                flag.free();
                if ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_generic_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct Worker { value: i32 }

            impl Worker {
                async fn compute(&self, delta: i32) -> i32 {
                    self.value + delta
                }
            }

            async fn main() -> i32 {
                let worker = Worker { value: 40 };
                let method_task = spawn(worker.compute(2));
                let generic_task = spawn(passthrough(42));
                let method_value = await method_task;
                let generic_value = await generic_task;
                if method_value == 42 && generic_value == 42 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_select_generic() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn delayed_msg(a: i32, b: i32, ms: i32) -> Msg {
                sleep_ms(ms).await;
                Msg { a, b }
            }

            async fn main() -> i32 {
                var msg = Msg { a: 0, b: 0 };
                let got = select!(
                    join_handle(spawn(delayed_msg(7, 0, 30))),
                    join_handle(spawn(delayed_msg(20, 22, 1))),
                    join_handle(spawn(delayed_msg(9, 0, 60))),
                    &mut msg
                );
                if got && msg.a + msg.b == 42 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_timeout_macro() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn delayed(value: i32, ms: i32) -> i32 {
                sleep_ms(ms).await;
                value
            }

            async fn main() -> i32 {
                var value = 0;
                let completed = timeout!(delayed(42, 1), 100, &mut value);
                var timed_value = -1;
                let timed = timeout!(delayed(42, 50), 5, &mut timed_value);
                if completed && value == 42 && !timed && timed_value == -1 {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_sync_bound() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;
            fn main() -> i32 {
                require_sync(42)
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_sync_references() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;
            fn main() -> i32 {
                let value = 42;
                let shared = &value;
                let _ = require_sync(shared);
                let mut mutable = 42;
                let _ = require_sync(&mut mutable);
                42
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn rejects_non_sync_bound() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;
            trait Marker { fn value(&self) -> i32; }
            struct Item { v: i32 }
            impl Marker for Item { fn value(&self) -> i32 { self.v } }
            fn main() -> i32 {
                let item = Item { v: 1 };
                let dynamic: &dyn Marker = &item;
                let _ = require_sync(dynamic);
                0
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        match project.build(&output, &options()) {
            Err(ProjectError::TypeCheck(message)) => {
                assert!(message.contains("SAQ1018"), "{message}");
                assert!(message.contains("Sync"), "{message}");
            }
            other => panic!("expected a Sync type-check failure, got {other:?}"),
        }
    }

    #[test]
    fn builds_and_runs_cross_module_variadic_macros() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn delayed(value: i32, ms: i32) -> i32 {
                sleep_ms(ms).await;
                value
            }

            async fn main() -> i32 {
                let values = join!(
                    join_handle(spawn(delayed(20, 1))),
                    join_handle(spawn(delayed(11, 1))),
                    join_handle(spawn(delayed(5, 1))),
                    join_handle(spawn(delayed(6, 1)))
                );
                let sum = values[0] + values[1] + values[2] + values[3];
                let selected = select!(
                    join_handle(spawn(delayed(7, 30))),
                    join_handle(spawn(delayed(42, 1))),
                    join_handle(spawn(delayed(9, 60))),
                    join_handle(spawn(delayed(11, 45)))
                );
                if sum == 42 && selected == 42 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_semaphore() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            fn sem_hold(sem: Semaphore) {
                let _permit = sem.try_acquire();
            }

            async fn sem_worker(sem: Semaphore, count: i32) {
                var i = 0;
                while i < count {
                    var acquired = false;
                    while !acquired {
                        if sem.try_acquire_raw() {
                            acquired = true;
                        } else {
                            await yield_now();
                        }
                    }
                    sem.release();
                    i = i + 1;
                }
            }

            async fn main() -> i32 {
                let sem = semaphore(2);
                let a = spawn(sem_worker(sem, 100));
                let b = spawn(sem_worker(sem, 100));
                let c = spawn(sem_worker(sem, 100));
                let _ = await a;
                let _ = await b;
                let _ = await c;
                let ok = sem.available() == 2;
                sem_hold(sem);
                let drop_ok = sem.available() == 2;
                sem.free();
                if ok && drop_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_owned_sync() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct AppProbe { value: i32 }

            impl Clone for AppProbe {
                fn clone_into(&self, out: &mut AppProbe) {
                    *out = AppProbe { value: self.value };
                }
            }

            impl Drop for AppProbe {
                fn drop(&mut self) {
                    if self.value != 0 {
                        let file = open_file("/tmp/saqima-network-owned-sync.txt", "a");
                        let _ = file.try_write_line("dropped");
                        file.free();
                    }
                }
            }

            async fn main() -> i32 {
                let _ = remove_file("/tmp/saqima-network-owned-sync.txt");
                let sample = AppProbe { value: 0 };
                let mutex = owned_mutex(&sample);
                owned_mutex_lock(mutex).await;
                mutex.set(AppProbe { value: 7 });
                mutex.unlock();
                mutex.free();
                let mutex_ok = file_exists("/tmp/saqima-network-owned-sync.txt");
                let _ = remove_file("/tmp/saqima-network-owned-sync.txt");

                let rwlock = owned_rwlock(&sample);
                owned_rwlock_write_lock(rwlock).await;
                rwlock.set(AppProbe { value: 9 });
                rwlock.unlock();
                rwlock.free();
                let rwlock_ok = file_exists("/tmp/saqima-network-owned-sync.txt");
                let _ = remove_file("/tmp/saqima-network-owned-sync.txt");

                if mutex_ok && rwlock_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_owned_broadcast_watch() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct AppProbe { value: i32 }

            impl Clone for AppProbe {
                fn clone_into(&self, out: &mut AppProbe) {
                    *out = AppProbe { value: self.value };
                }
            }

            impl Drop for AppProbe {
                fn drop(&mut self) {
                    if self.value != 0 {
                        let file = open_file("/tmp/saqima-network-owned-bw.txt", "a");
                        let _ = file.try_write_line("dropped");
                        file.free();
                    }
                }
            }

            async fn main() -> i32 {
                let _ = remove_file("/tmp/saqima-network-owned-bw.txt");
                let sample = AppProbe { value: 0 };
                let hub = owned_broadcast(&sample);
                let tx = hub.sender();
                let rx = hub.subscribe();
                let sent = owned_broadcast_send(tx, AppProbe { value: 7 });
                var out = AppProbe { value: 0 };
                let got = owned_broadcast_recv(rx, &mut out).await;
                let value_ok = out.value == 7;
                out.value = 0;
                rx.free();
                hub.free();
                let bcast_ok = sent == 0 && got && value_ok
                    && file_exists("/tmp/saqima-network-owned-bw.txt");
                let _ = remove_file("/tmp/saqima-network-owned-bw.txt");

                let watch = owned_watch(&sample);
                let wtx = watch.sender();
                let wrx = watch.subscribe();
                owned_watch_send(wtx, AppProbe { value: 9 });
                var wout = AppProbe { value: 0 };
                let wgot = owned_watch_recv(wrx, &mut wout).await;
                let wvalue_ok = wout.value == 9;
                wout.value = 0;
                wrx.free();
                watch.free();
                let watch_ok = wgot && wvalue_ok
                    && file_exists("/tmp/saqima-network-owned-bw.txt");
                let _ = remove_file("/tmp/saqima-network-owned-bw.txt");

                if bcast_ok && watch_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_owned_mpsc() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            struct AppDropProbe { value: i32 }

            impl Drop for AppDropProbe {
                fn drop(&mut self) {
                    if self.value != 0 {
                        let file = open_file("/tmp/saqima-network-owned-driver.txt", "a");
                        let _ = file.try_write_line("dropped");
                        file.free();
                    }
                }
            }

            async fn main() -> i32 {
                let _ = remove_file("/tmp/saqima-network-owned-driver.txt");
                let sample = AppDropProbe { value: 0 };
                let channel = owned_mpsc(&sample);
                let tx = channel.sender();
                let rx = channel.receiver();
                let sent = owned_mpsc_send(tx, AppDropProbe { value: 42 });
                var out = AppDropProbe { value: 0 };
                let got = owned_mpsc_recv(rx, &mut out).await;
                let value_ok = out.value == 42;
                out.value = 0;
                channel.free();
                let recv_ok = sent == 0 && got && value_ok;

                let drop_channel = owned_mpsc(&sample);
                let drop_tx = drop_channel.sender();
                let _ = owned_mpsc_send(drop_tx, AppDropProbe { value: 7 });
                drop_channel.free();
                let drop_ok = file_exists("/tmp/saqima-network-owned-driver.txt");
                let _ = remove_file("/tmp/saqima-network-owned-driver.txt");

                if recv_ok && drop_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn rejects_process_wrapper_calls_without_the_process_effect() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let child = spawn_process("/bin/sleep", "1");
                child.free();
                0
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let checked = project.check();
        assert!(!checked.is_ok());
        assert!(
            checked
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "SAQ1035"),
            "{:?}",
            checked.diagnostics
        );
    }

    #[test]
    fn builds_and_runs_process_argv_env_cwd_and_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 !{Process} {
                let printf = spawn_process_argv("/usr/bin/printf", "[%s]\na b", "", "");
                let printf_line = process_read_line(&printf).await;
                let printf_has_line = printf_line.is_line();
                let printf_text = printf_line.line;
                let printf_ok = printf_has_line && string_eq(printf_text, "[a b]");
                let printf_status = process_wait(&printf).await;
                printf.free();

                let stderr_child = spawn_process_argv(
                    "/bin/sh",
                    "-c\necho boom >&2",
                    "",
                    ""
                );
                let error_line = process_read_stderr_line(&stderr_child).await;
                let error_has_line = error_line.is_line();
                let error_text = error_line.line;
                let stderr_ok = error_has_line && string_eq(error_text, "boom");
                let stderr_status = process_wait(&stderr_child).await;
                stderr_child.free();

                let pwd = spawn_process_argv("/bin/pwd", "", "/", "");
                let pwd_line = process_read_line(&pwd).await;
                let pwd_has_line = pwd_line.is_line();
                let pwd_text = pwd_line.line;
                let cwd_ok = pwd_has_line && string_eq(pwd_text, "/");
                let pwd_status = process_wait(&pwd).await;
                pwd.free();

                let env = spawn_process_argv(
                    "/usr/bin/env",
                    "",
                    "",
                    "SAQ_PROCESS_TEST=works"
                );
                let env_line = process_read_line(&env).await;
                let env_has_line = env_line.is_line();
                let env_text = env_line.line;
                let env_ok = env_has_line && string_eq(env_text, "SAQ_PROCESS_TEST=works");
                let env_status = process_wait(&env).await;
                env.free();

                let missing = spawn_process_argv("/no/such/saqima-program", "", "", "");
                let missing_status = process_wait(&missing).await;
                missing.free();

                if printf_ok
                    && printf_status == 0
                    && stderr_ok
                    && stderr_status == 0
                    && cwd_ok
                    && pwd_status == 0
                    && env_ok
                    && env_status == 0
                    && missing_status == 127
                {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_tcp_reactor_readiness() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let listener = tcp_listen("127.0.0.1", 0);
                let port = listener.port();
                let client = tcp_connect_timeout("127.0.0.1", port, 1000).await;
                let server = tcp_accept(&listener).await;
                let no_data = !server.wait_readable(5);
                let writable = client.wait_writable(1000);
                let sent = tcp_write_line(&client, "reactor").await;
                let readable = server.wait_readable(1000);
                let line = tcp_read_line(&server).await;
                let line_has = line.is_line();
                let line_text = line.line;
                let line_ok = line_has && string_eq(line_text, "reactor");
                client.free();
                server.free();
                listener.free();
                if no_data && writable && sent && readable && line_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_std_math_module() {
        let dir = tempfile::tempdir().unwrap();
        let core = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-std/src/core.sqi");
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-std/src/math.sqi");
        std::fs::copy(core, dir.path().join("core.sqi")).unwrap();
        std::fs::copy(library, dir.path().join("math.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import math;

            fn main() -> i32 {
                let gcd_ok = gcd(54, 24) == 6 && gcd(-54, 24) == 6;
                let prime_ok = is_prime(2) && is_prime(97) && !is_prime(1) && !is_prime(91);
                let clamp_ok = clamp(15, 0, 10) == 10 && clamp(-5, 0, 10) == 0;
                let abs_ok = abs(-9) == 9;
                if gcd_ok && prime_ok && clamp_ok && abs_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_process_vectors_with_newlines_and_path() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 !{Process} {
                let argv = new_process_vector();
                let _ = argv.push("[%s]");
                let _ = argv.push("line1\nline2");
                let empty_env = new_process_vector();
                let printf = spawn_process_vectors("/usr/bin/printf", argv, "", empty_env);
                let first = process_read_line(&printf).await;
                let second = process_read_line(&printf).await;
                let printf_status = process_wait(&printf).await;
                printf.free();
                let first_has_line = first.is_line();
                let first_text = first.line;
                let second_has_line = second.is_line();
                let second_text = second.line;
                let newline_ok = first_has_line
                    && string_eq(first_text, "[line1")
                    && second_has_line
                    && string_eq(second_text, "line2]")
                    && printf_status == 0;

                let env = new_process_vector();
                let _ = env.push("SAQ_VECTOR_ENV=works");
                let env_child = spawn_process_vectors("/usr/bin/env", new_process_vector(), "", env);
                let env_line = process_read_line(&env_child).await;
                let path_line = process_read_line(&env_child).await;
                let env_status = process_wait(&env_child).await;
                env_child.free();
                let env_has_line = env_line.is_line();
                let env_text = env_line.line;
                let path_has_line = path_line.is_line();
                let path_text = path_line.line;
                let env_ok = env_has_line
                    && string_eq(env_text, "SAQ_VECTOR_ENV=works")
                    && path_has_line
                    && str_len(path_text) > 5
                    && env_status == 0;

                if newline_ok && env_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_process_cancel_scope_and_exit_status() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 !{Process} {
                let failed = spawn_process("/usr/bin/false", "");
                let status = process_wait(&failed).await;
                let code = failed.exit_code();
                let normal_signal = failed.termination_signal();
                failed.free();

                let sleeper = spawn_process("/bin/sleep", "5");
                let cancel_status = sleeper.cancel(50);
                let cancel_signal = sleeper.termination_signal();
                let running = sleeper.is_running();
                sleeper.free();

                let scoped = process {
                    let child = spawn_process("/bin/sleep", "5");
                    child.pid()
                };
                let invalid = process_cancel(0, 10);
                if status == 1
                    && code == 1
                    && normal_signal == 0
                    && (cancel_status == 143 || cancel_status == 137)
                    && (cancel_signal == 15 || cancel_signal == 9)
                    && !running
                    && scoped > 0
                    && invalid == -1
                {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_process() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 !{Process} {
                let echo = spawn_process("/bin/echo", "hello");
                let line = process_read_line(&echo).await;
                let echo_line_ok = line.is_line();
                let echo_text_ok = string_eq(line.line, "hello");
                let echo_status = process_wait(&echo).await;
                echo.free();

                let cat = spawn_process("/bin/cat", "");
                let wrote = process_write_line(&cat, "world").await;
                cat.close_stdin();
                let cat_line = process_read_line(&cat).await;
                let cat_line_ok = cat_line.is_line();
                let cat_text_ok = string_eq(cat_line.line, "world");
                let cat_status = process_wait(&cat).await;
                cat.free();

                var ok = 1;
                if !echo_line_ok { ok = 0; }
                if !echo_text_ok { ok = 0; }
                if echo_status != 0 { ok = 0; }
                if !wrote { ok = 0; }
                if !cat_line_ok { ok = 0; }
                if !cat_text_ok { ok = 0; }
                if cat_status != 0 { ok = 0; }
                if ok == 1 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_unix() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let _ = remove_file("/tmp/saqima-network-unix-driver.sock");
                let listener = unix_listen("/tmp/saqima-network-unix-driver.sock");
                let client = unix_connect("/tmp/saqima-network-unix-driver.sock").await;
                let server = unix_accept(&listener).await;
                let sent = unix_write_line(&client, "hello").await;
                let line = unix_read_line(&server).await;
                let line_ok = line.is_line();
                let text_ok = string_eq(line.line, "hello");
                client.free();
                server.free();
                listener.free();
                let _ = remove_file("/tmp/saqima-network-unix-driver.sock");
                if sent && line_ok && text_ok { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_join_set_generic() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn msg_pair(a: i32, b: i32) -> Msg {
                Msg { a, b }
            }

            async fn delayed_msg(a: i32, b: i32, ms: i32) -> Msg {
                sleep_ms(ms).await;
                Msg { a, b }
            }

            async fn main() -> i32 {
                let set = join_set(Msg { a: 0, b: 0 });
                set.push(join_handle(spawn(msg_pair(10, 11))));
                set.push(join_handle(spawn(msg_pair(5, 11))));
                set.push(join_handle(spawn(msg_pair(2, 3))));
                var total = 0;
                var i = 0;
                while i < 3 {
                    var msg = Msg { a: 0, b: 0 };
                    let got = join_set_next(set, &mut msg).await;
                    if got { total = total + msg.a + msg.b; }
                    i = i + 1;
                }
                set.free();

                let select_set = join_set(Msg { a: 0, b: 0 });
                select_set.push(join_handle(spawn(delayed_msg(7, 0, 30))));
                select_set.push(join_handle(spawn(delayed_msg(20, 22, 1))));
                select_set.push(join_handle(spawn(delayed_msg(9, 0, 60))));
                var first = Msg { a: 0, b: 0 };
                let got = join_set_select_first(select_set, &mut first).await;
                select_set.free();

                if total == 42 && got && first.a + first.b == 42 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_join_set() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn delayed(value: i32, ms: i32) -> i32 {
                sleep_ms(ms).await;
                value
            }

            async fn main() -> i32 {
                let set = join_set_i32();
                set.push(join_handle(spawn(delayed(20, 1))));
                set.push(join_handle(spawn(delayed(11, 1))));
                set.push(join_handle(spawn(delayed(11, 1))));
                let sum = join_set_sum(set).await;
                set.free();

                let select_set = join_set_i32();
                select_set.push(join_handle(spawn(delayed(7, 30))));
                select_set.push(join_handle(spawn(delayed(42, 1))));
                select_set.push(join_handle(spawn(delayed(9, 60))));
                let first = join_set_select(select_set).await;
                select_set.free();

                if sum == 42 && first == 42 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_join3_select3() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn delayed(value: i32, ms: i32) -> i32 {
                sleep_ms(ms).await;
                value
            }

            async fn main() -> i32 {
                let a = join_handle(spawn(delayed(20, 1)));
                let b = join_handle(spawn(delayed(11, 1)));
                let c = join_handle(spawn(delayed(11, 1)));
                let triple = join3(a, b, c).await;
                let join_ok = triple.first + triple.second + triple.third == 42;
                let fast = join_handle(spawn(delayed(42, 1)));
                let middle = join_handle(spawn(delayed(7, 30)));
                let late = join_handle(spawn(delayed(9, 60)));
                let selected = select3_join_i32(fast, middle, late).await;
                if join_ok && selected == 42 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn slowish(value: i32, ms: i32) -> i32 {
                sleep_ms(ms).await;
                value
            }

            async fn main() -> i32 {
                var value = 0;
                let completed = timeout_into(join_handle(spawn(slowish(42, 1))), 100, &mut value).await;
                var timed_value = -1;
                let timed = timeout_into(join_handle(spawn(slowish(42, 50))), 5, &mut timed_value).await;
                if completed && value == 42 && !timed && timed_value == -1 {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_fs() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let _ = remove_file("/tmp/saqima-network-fs-driver.txt");
                let writer = open_file("/tmp/saqima-network-fs-driver.txt", "w");
                let wrote = write_file_line(&writer, "hello").await;
                writer.free();
                let reader = open_file("/tmp/saqima-network-fs-driver.txt", "r");
                let line = read_file_line(&reader).await;
                let line_ok = line.is_line();
                let text_ok = string_eq(line.line, "hello");
                reader.free();
                let removed = remove_file("/tmp/saqima-network-fs-driver.txt");
                if wrote && line_ok && text_ok && removed { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_udp() {
        let dir = tempfile::tempdir().unwrap();
        let library = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../libs/saqima-network/src/network.sqi");
        std::fs::copy(library, dir.path().join("network.sqi")).unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import network;

            async fn main() -> i32 {
                let a = udp_bind("127.0.0.1", 0);
                let b = udp_bind("127.0.0.1", 0);
                let a_port = a.port();
                let b_port = b.port();
                let sent = udp_send_to(&a, "127.0.0.1", b_port, "ping").await;
                let packet = udp_recv_from(&b).await;
                let packet_ok = packet.is_packet();
                let peer_port = packet.port;
                let text_ok = string_eq(packet.line, "ping");
                let port_ok = peer_port == a_port;
                let reply = udp_send_to(&b, "127.0.0.1", a_port, "pong").await;
                let back = udp_recv_from(&a).await;
                let back_ok = back.is_packet();
                let back_text = string_eq(back.line, "pong");
                a.free();
                b.free();
                if sent && packet_ok && text_ok && port_ok && reply && back_ok && back_text {
                    42
                } else {
                    1
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_rwlock_semaphore() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.sync;
            pub struct RwLockI32 { ptr: u64 }
            pub struct SemaphoreI32 { ptr: u64 }
            pub fn rwlock_i32(value: i32) -> RwLockI32 {
                RwLockI32 { ptr: rwlock_i32_new(value) }
            }
            pub fn semaphore_i32(count: i32) -> SemaphoreI32 {
                SemaphoreI32 { ptr: semaphore_i32_new(count) }
            }
            impl RwLockI32 {
                pub fn try_write_lock(&self) -> bool { rwlock_i32_try_write_lock(self.ptr) == 1 }
                pub fn unlock(&self) { rwlock_i32_unlock(self.ptr); }
                pub fn get(&self) -> i32 { rwlock_i32_get(self.ptr) }
                pub fn set(&self, value: i32) { rwlock_i32_set(self.ptr, value); }
            }
            impl SemaphoreI32 {
                pub fn try_acquire(&self) -> bool { semaphore_i32_try_acquire(self.ptr) == 1 }
                pub fn release(&self) { semaphore_i32_release(self.ptr); }
                pub fn count(&self) -> i32 { semaphore_i32_count(self.ptr) }
            }
            pub async fn rwlock_write_lock(lock: RwLockI32) {
                var locked = false;
                while !locked {
                    if lock.try_write_lock() {
                        locked = true;
                    } else {
                        await yield_now();
                    }
                }
            }
            pub async fn semaphore_acquire(sem: SemaphoreI32) {
                var acquired = false;
                while !acquired {
                    if sem.try_acquire() {
                        acquired = true;
                    } else {
                        await yield_now();
                    }
                }
            }
            pub async fn rw_increment(lock: RwLockI32, count: i32) {
                var i = 0;
                while i < count {
                    await rwlock_write_lock(lock);
                    lock.set(lock.get() + 1);
                    lock.unlock();
                    i = i + 1;
                }
            }
            pub async fn sem_worker(sem: SemaphoreI32, count: i32) {
                var i = 0;
                while i < count {
                    await semaphore_acquire(sem);
                    sem.release();
                    i = i + 1;
                }
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.sync;
            async fn main() -> i32 {
                let rw = rwlock_i32(0);
                let a = spawn(rw_increment(rw, 100));
                let b = spawn(rw_increment(rw, 100));
                let _ = await a;
                let _ = await b;
                let sem = semaphore_i32(2);
                let c = spawn(sem_worker(sem, 100));
                let d = spawn(sem_worker(sem, 100));
                let e = spawn(sem_worker(sem, 100));
                let _ = await c;
                let _ = await d;
                let _ = await e;
                if rw.get() == 200 && sem.count() == 2 { 42 } else { 1 }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_mutex_i32() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.mutex;
            pub struct MutexI32 { ptr: u64 }
            pub fn mutex_i32(value: i32) -> MutexI32 {
                MutexI32 { ptr: mutex_i32_new(value) }
            }
            impl MutexI32 {
                pub fn try_lock(&self) -> bool { mutex_i32_try_lock(self.ptr) == 1 }
                pub fn unlock(&self) { mutex_i32_unlock(self.ptr); }
                pub fn get(&self) -> i32 { mutex_i32_get(self.ptr) }
                pub fn set(&self, value: i32) { mutex_i32_set(self.ptr, value); }
            }
            pub async fn mutex_lock(m: MutexI32) {
                var locked = false;
                while !locked {
                    if m.try_lock() {
                        locked = true;
                    } else {
                        await yield_now();
                    }
                }
            }
            pub async fn mutex_increment(m: MutexI32, count: i32) {
                var i = 0;
                while i < count {
                    await mutex_lock(m);
                    m.set(m.get() + 1);
                    m.unlock();
                    i = i + 1;
                }
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.mutex;
            async fn main() -> i32 {
                let m = mutex_i32(0);
                let a = spawn(mutex_increment(m, 100));
                let b = spawn(mutex_increment(m, 100));
                let _ = await a;
                let _ = await b;
                m.get()
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(200));
    }

    #[test]
    fn builds_and_runs_cross_module_mpsc_i32() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.mpsc;
            pub struct SenderI32 { ptr: u64 }
            pub struct ReceiverI32 { ptr: u64 }
            pub struct ChannelI32 { ptr: u64 }
            pub struct RecvI32 { pub status: i32, pub value: i32 }

            pub fn channel_i32() -> ChannelI32 {
                ChannelI32 { ptr: mpsc_i32_new() }
            }
            impl ChannelI32 {
                pub fn sender(&self) -> SenderI32 { SenderI32 { ptr: self.ptr } }
                pub fn receiver(&self) -> ReceiverI32 { ReceiverI32 { ptr: self.ptr } }
            }
            impl SenderI32 {
                pub fn send(&self, value: i32) -> i32 { mpsc_i32_send(self.ptr, value) }
                pub fn close(&self) { mpsc_i32_close(self.ptr); }
            }
            impl ReceiverI32 {
                pub fn try_recv(&self) -> RecvI32 {
                    let raw = mpsc_i32_try_recv(self.ptr);
                    if raw >= (0 as i64) {
                        RecvI32 { status: 0, value: raw as i32 }
                    } else if raw == (-2 as i64) {
                        RecvI32 { status: 2, value: 0 }
                    } else {
                        RecvI32 { status: 1, value: 0 }
                    }
                }
            }
            pub async fn mpsc_recv(rx: ReceiverI32) -> i32 {
                var result = -1;
                var done = false;
                while !done {
                    let r = rx.try_recv();
                    if r.status == 0 {
                        result = r.value;
                        done = true;
                    } else if r.status == 2 {
                        done = true;
                    } else {
                        await yield_now();
                    }
                }
                result
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.mpsc;
            async fn producer(tx: SenderI32) {
                tx.send(20);
                tx.send(22);
                tx.close();
            }
            async fn consumer(rx: ReceiverI32) -> i32 {
                let a = await mpsc_recv(rx);
                let b = await mpsc_recv(rx);
                a + b
            }
            async fn main() -> i32 {
                let ch = channel_i32();
                let tx = ch.sender();
                let rx = ch.receiver();
                let p = spawn(producer(tx));
                let c = spawn(consumer(rx));
                let _ = await p;
                await c
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_generic_join_handle() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.tokio;
            pub struct JoinHandle<T> {
                task: Task<T>,
            }
            impl<T> JoinHandle<T> {
                pub async fn join(self) -> T {
                    await self.task
                }
            }
            pub fn join_handle<T>(task: Task<T>) -> JoinHandle<T> {
                JoinHandle { task }
            }
            pub async fn join_task<T>(h: JoinHandle<T>) -> T {
                await h.task
            }
            pub async fn work(value: i32) -> i32 {
                await yield_now();
                value * 2
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.tokio;
            async fn main() -> i32 {
                let first = join_handle(spawn(work(20)));
                let second = join_handle(spawn(work(1)));
                let a = await first.join();
                let b = await join_task(second);
                a + b
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_c_ffi() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            r#"
            module lib.ffi;
            #[ffi(C)]
            extern "C" fn abs(value: i32) -> i32;
            pub fn distance(value: i32) -> i32 { abs(value) }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.ffi;
            fn main() -> i32 { distance(-42) }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn builds_and_runs_cross_module_multishot() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("choose.sqi"),
            r#"
            module lib.choose;
            pub effect Choose { fn choose() -> i32; }
            pub fn helper() -> i32 !{Choose} {
                Choose.choose()
            }
            "#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            r#"
            module app.main;
            import lib.choose;
            struct Handler {}
            impl Choose for Handler {
                fn choose(&self) -> i32 {
                    resume(1) + resume(2)
                }
            }
            fn main() -> i32 {
                handle Choose with Handler {} {
                    helper() * 10
                }
            }
            "#,
        )
        .unwrap();
        let project = Project::load(dir.path()).unwrap();
        let output = dir.path().join("app");
        let checked = project.build(&output, &options()).unwrap();
        assert!(checked.is_ok(), "{:?}", checked.diagnostics);
        let result = Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(30));
    }

    #[test]
    fn rejects_missing_imports() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("main.sqi"),
            "module app; import missing.module; fn main() -> i32 { 0 }",
        )
        .unwrap();
        assert!(matches!(
            Project::load(dir.path()),
            Err(ProjectError::MissingImport { .. })
        ));
    }

    #[test]
    fn rejects_cycles() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("a.sqi"),
            "module a; import b; fn a() -> i32 { 0 }",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("b.sqi"),
            "module b; import a; fn b() -> i32 { 0 }",
        )
        .unwrap();
        assert!(matches!(
            Project::load(dir.path()),
            Err(ProjectError::Cycle(_))
        ));
    }

    #[test]
    fn rejects_duplicate_modules() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.sqi"), "module same; fn a() -> i32 { 0 }").unwrap();
        std::fs::write(dir.path().join("b.sqi"), "module same; fn b() -> i32 { 0 }").unwrap();
        assert!(matches!(
            Project::load(dir.path()),
            Err(ProjectError::DuplicateModule(_))
        ));
    }
}
