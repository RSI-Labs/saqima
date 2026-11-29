//! Project-level compilation.
//!
//! A project is a directory of `.sqi` files. Each file declares its module;
//! imports are resolved by module name, dependencies are topologically sorted,
//! public exports become the external symbol table, and each module is checked
//! and lowered separately before the LLVM IR files are linked together.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use saqima_ast::Module;
use saqima_codegen_llvm::{
    emit_llvm_ir_from_canonical, link_llvm_ir, CodegenError, CodegenOptions,
};
use saqima_common::{hash_str, ContentHash, Diagnostic, Span};
use saqima_interface::ModuleInterface;
use saqima_ir::CanonicalModule;
use saqima_parser::parse_module;
use saqima_typeck::{collect_exports, exports_from_program, Externals, TypeChecker, TypedProgram};
use thiserror::Error;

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
    #[error("dependency cycle: {0}")]
    Cycle(String),
    #[error("type check failed:\n{0}")]
    TypeCheck(String),
    #[error("code generation failed: {0}")]
    Codegen(String),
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
}

#[derive(Debug, Clone)]
pub struct ProjectCheck {
    pub modules: Vec<ProjectModuleCheck>,
    pub diagnostics: Vec<Diagnostic>,
}

impl ProjectCheck {
    pub fn is_ok(&self) -> bool {
        self.diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.is_error())
    }

    pub fn module(&self, name: &str) -> Option<&ProjectModuleCheck> {
        self.modules.iter().find(|module| module.name == name)
    }
}

#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub modules: BTreeMap<String, ProjectModule>,
    pub dependencies: BTreeMap<String, Vec<String>>,
    pub order: Vec<String>,
}

impl Project {
    pub fn load(root: impl AsRef<Path>) -> Result<Self, ProjectError> {
        let root = root.as_ref().to_path_buf();
        let mut paths = Vec::new();
        collect_sqi_files(&root, &mut paths)?;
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
        let mut modules = Vec::new();
        let mut globals = Vec::new();
        let mut exports_by_name: BTreeMap<String, Externals> = BTreeMap::new();

        for name in &self.order {
            let Some(module) = self.modules.get(name) else {
                continue;
            };
            let mut externals = Externals::default();
            let mut diagnostics = Vec::new();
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
            }
            let checked = TypeChecker::with_externals(module.ast.clone(), externals).run();
            diagnostics.extend(checked.diagnostics);
            let interface = module
                .interface
                .clone()
                .unwrap_or_else(|| ModuleInterface::from_ast(&module.ast));
            let interface_hash = module
                .interface_hash
                .unwrap_or_else(|| interface.interface_content_hash());
            let exports = checked
                .program
                .as_ref()
                .map(exports_from_program)
                .unwrap_or_else(|| module.exports.clone());
            exports_by_name.insert(name.clone(), exports);
            globals.extend(diagnostics.clone());
            modules.push(ProjectModuleCheck {
                name: name.clone(),
                path: module.path.clone(),
                interface,
                interface_hash,
                program: checked.program,
                diagnostics,
            });
        }

        // Codegen closure: every module gets the bodies of every other module.
        // This lets an imported generic body call private generic helpers and
        // lets the importer emit the declarations it needs for non-generic
        // helpers, without exposing those names to type checking.
        let mut all_functions = BTreeMap::new();
        let mut all_methods = BTreeMap::new();
        for module in &modules {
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
        for module in &mut modules {
            if let Some(program) = &mut module.program {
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

        ProjectCheck {
            modules,
            diagnostics: globals,
        }
    }

    /// Check, lower every module and link one executable.
    pub fn build(
        &self,
        output: &Path,
        options: &CodegenOptions,
    ) -> Result<ProjectCheck, ProjectError> {
        let check = self.check();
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
            let mut module_options = options.clone();
            module_options.effect_runtime = program.functions.contains_key("main");
            module_options.task_runtime = program.functions.contains_key("main");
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
        Ok(check)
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

fn collect_sqi_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), ProjectError> {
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
            collect_sqi_files(&path, out)?;
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("sqi") {
            out.push(path);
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
