//! Command-line argument parsing and interactive terminal helpers mirroring
//! the compiled `cli` tool module.

use std::io::{self, Write};

/// Snapshot of the process argument vector.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Args {
    values: Vec<String>,
}

impl Args {
    /// Read `std::env::args`.
    pub fn new() -> Self {
        Self {
            values: std::env::args().collect(),
        }
    }

    /// Build from an explicit argument vector.
    pub fn from_values(values: impl IntoIterator<Item = String>) -> Self {
        Self {
            values: values.into_iter().collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn program(&self) -> &str {
        self.values.first().map(String::as_str).unwrap_or("")
    }

    pub fn get(&self, index: usize) -> Option<&str> {
        self.values.get(index).map(String::as_str)
    }

    pub fn has_flag(&self, flag: &str) -> bool {
        let prefix = format!("{flag}=");
        self.values
            .iter()
            .skip(1)
            .any(|value| value == flag || value.starts_with(&prefix))
    }

    pub fn value_of(&self, flag: &str) -> Option<&str> {
        let prefix = format!("{flag}=");
        self.values
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(index, value)| {
                if value == flag {
                    self.values.get(index + 1).map(String::as_str)
                } else {
                    value.strip_prefix(&prefix)
                }
            })
    }

    pub fn positional_count(&self) -> usize {
        self.values
            .iter()
            .skip(1)
            .filter(|value| !value.starts_with('-'))
            .count()
    }

    pub fn positional(&self, position: usize) -> Option<&str> {
        self.values
            .iter()
            .skip(1)
            .filter(|value| !value.starts_with('-'))
            .nth(position)
            .map(String::as_str)
    }

    pub fn usage(&self, summary: &str) {
        println!("{} {}", self.program(), summary);
    }
}

/// A routable subcommand.
#[derive(Debug, Clone)]
pub struct Command {
    pub name: String,
    pub summary: String,
    pub handler: fn(&Args) -> i32,
}

impl Command {
    pub fn new(
        name: impl Into<String>,
        summary: impl Into<String>,
        handler: fn(&Args) -> i32,
    ) -> Self {
        Self {
            name: name.into(),
            summary: summary.into(),
            handler,
        }
    }
}

/// Generate `NAME VERSION\n` for `--version`.
pub fn version_text(program: &str, version: &str) -> String {
    format!("{program} {version}\n")
}

/// Generate a single usage line.
pub fn usage_text(program: &str, synopsis: &str) -> String {
    format!("{program} {synopsis}\n")
}

/// Generate complete help for an application and its subcommands.
pub fn help_text(
    program: &str,
    version: &str,
    description: &str,
    synopsis: &str,
    commands: &[&Command],
) -> String {
    let mut output = String::new();
    output.push_str(&format!("{program} {version}\n\n"));
    output.push_str(description);
    output.push_str("\n\nUsage:\n  ");
    output.push_str(program);
    output.push(' ');
    output.push_str(synopsis);
    output.push_str("\n\nCommands:\n");
    for command in commands {
        output.push_str(&format!("  {}  {}\n", command.name, command.summary));
    }
    output.push_str("\nOptions:\n");
    output.push_str("  -h, --help     Print help\n");
    output.push_str("  -V, --version  Print version\n");
    output
}

/// Print complete help to stdout.
pub fn show_help(
    program: &str,
    version: &str,
    description: &str,
    synopsis: &str,
    commands: &[&Command],
) {
    print!(
        "{}",
        help_text(program, version, description, synopsis, commands)
    );
}

/// Return the index of the first argument matching a command name.
pub fn command_index(args: &Args, commands: &[&Command]) -> Option<usize> {
    for value in args.values.iter().skip(1) {
        if let Some(index) = commands.iter().position(|command| command.name == *value) {
            return Some(index);
        }
    }
    None
}

/// Generate a shell completion script for `bash`, `zsh` or `fish`.
pub fn completion_script(program: &str, shell: &str, commands: &[&Command]) -> String {
    let words = commands
        .iter()
        .map(|command| command.name.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    match shell {
        "bash" => format!("# bash completion for {program}\ncomplete -W \"{words}\" {program}\n"),
        "zsh" => format!("#compdef {program}\n_arguments '1:command:({words})'\n"),
        "fish" => format!("complete -c {program} -f -a \"{words}\"\n"),
        _ => String::new(),
    }
}

/// Print a command-line error and return exit code `2`.
pub fn usage_error(message: &str) -> i32 {
    eprintln!("error: {message}");
    2
}

/// Dispatch built-in help/version/completion handling and route a subcommand.
pub fn dispatch(
    program: &str,
    version: &str,
    description: &str,
    synopsis: &str,
    args: &Args,
    commands: &[&Command],
) -> i32 {
    if args.has_flag("--help") || args.has_flag("-h") {
        show_help(program, version, description, synopsis, commands);
        return 0;
    }
    if args.has_flag("--version") || args.has_flag("-V") {
        print!("{}", version_text(program, version));
        return 0;
    }

    let first = args.positional(0).unwrap_or("");
    if first == "help" {
        show_help(program, version, description, synopsis, commands);
        return 0;
    }
    if args.has_flag("--completion") || first == "completion" {
        let shell = args
            .value_of("--shell")
            .filter(|value| !value.is_empty())
            .or_else(|| {
                args.value_of("--completion")
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or("");
        if shell.is_empty() {
            return usage_error("completion requires --shell bash|zsh|fish");
        }
        let script = completion_script(program, shell, commands);
        if script.is_empty() {
            return usage_error("unknown completion shell");
        }
        print!("{script}");
        return 0;
    }

    match command_index(args, commands) {
        Some(index) => (commands[index].handler)(args),
        None => {
            let _ = usage_error("missing or unknown command");
            eprint!(
                "{}",
                help_text(program, version, description, synopsis, commands)
            );
            2
        }
    }
}

/// Return the value of a required flag, or `None` when absent or empty.
pub fn required_value(args: &Args, flag: &str) -> Option<String> {
    args.value_of(flag)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Whether `value` exactly matches one of `choices`.
pub fn one_of(value: &str, choices: &[&str]) -> bool {
    choices.contains(&value)
}

/// Inclusive numeric range check for positional/flag counts.
pub fn count_between(actual: i32, minimum: i32, maximum: i32) -> bool {
    actual >= minimum && actual <= maximum
}

/// Print `message` and return false when `condition` is false.
pub fn ensure(condition: bool, message: &str) -> bool {
    if !condition {
        let _ = usage_error(message);
    }
    condition
}

/// Write a prompt and read one line from stdin.
pub fn prompt(message: &str) -> String {
    print!("{message}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    line.trim_end_matches(['\n', '\r']).to_string()
}

/// Ask a yes/no question. Accepts `y`, `yes`, `true` and `1`.
pub fn confirm(message: &str) -> bool {
    let answer = prompt(&format!("{message} [y/N] ")).to_lowercase();
    matches!(answer.as_str(), "y" | "yes" | "true" | "1")
}

/// Print a simple progress bar.
pub fn progress(current: i32, total: i32, width: i32) {
    if total <= 0 || width <= 0 {
        return;
    }
    let clamped = current.clamp(0, total);
    let filled = (clamped * width / total) as usize;
    let empty = width as usize - filled;
    println!("[{}{}]", "#".repeat(filled), "-".repeat(empty));
}

/// Print a numbered menu and read a zero-based selection.
pub fn select(message: &str, options: i32) -> i32 {
    println!("{message}");
    for index in 0..options {
        println!("{index}) {index}");
    }
    prompt("> ")
        .parse::<i32>()
        .ok()
        .filter(|value| *value >= 0 && *value < options)
        .unwrap_or(-1)
}

/// Print a line to stdout.
pub fn say(message: &str) {
    println!("{message}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_and_progress_work() {
        let args = Args::from_values([
            "app".to_string(),
            "--verbose".to_string(),
            "--output".to_string(),
            "out".to_string(),
            "input".to_string(),
        ]);
        assert_eq!(args.len(), 5);
        assert_eq!(args.program(), "app");
        assert!(args.has_flag("--verbose"));
        assert_eq!(args.value_of("--output"), Some("out"));
        assert_eq!(args.positional_count(), 2);
        assert_eq!(args.positional(0), Some("out"));
        assert_eq!(args.positional(1), Some("input"));
        progress(1, 2, 10);
        say("ready");
    }

    fn build_handler(args: &Args) -> i32 {
        if args.has_flag("--verbose") {
            42
        } else {
            1
        }
    }

    fn run_handler(args: &Args) -> i32 {
        match required_value(args, "--output") {
            Some(value) if value == "app" => 42,
            _ => 1,
        }
    }

    #[test]
    fn help_version_completion_and_routing_work() {
        let build = Command::new("build", "Build the project", build_handler);
        let run = Command::new("run", "Run the project", run_handler);
        let commands = [&build, &run];

        let build_args = Args::from_values(["demo".into(), "build".into(), "--verbose".into()]);
        assert_eq!(command_index(&build_args, &commands), Some(0));
        assert_eq!(
            dispatch(
                "demo",
                "1.0.0",
                "Demo application",
                "<COMMAND> [OPTIONS]",
                &build_args,
                &commands,
            ),
            42
        );

        let run_args =
            Args::from_values(["demo".into(), "run".into(), "--output".into(), "app".into()]);
        assert_eq!(command_index(&run_args, &commands), Some(1));
        assert_eq!(
            dispatch(
                "demo",
                "1.0.0",
                "Demo application",
                "<COMMAND> [OPTIONS]",
                &run_args,
                &commands,
            ),
            42
        );

        let help = help_text(
            "demo",
            "1.0.0",
            "Demo application",
            "<COMMAND> [OPTIONS]",
            &commands,
        );
        assert!(help.contains("Usage:"));
        assert!(help.contains("Commands:"));
        assert!(help.contains("build  Build the project"));
        assert_eq!(version_text("demo", "1.0.0"), "demo 1.0.0\n");
        assert_eq!(usage_text("demo", "<COMMAND>"), "demo <COMMAND>\n");

        assert!(completion_script("demo", "bash", &commands).contains("complete -W"));
        assert!(completion_script("demo", "zsh", &commands).contains("#compdef demo"));
        assert!(completion_script("demo", "fish", &commands).contains("complete -c demo"));
        assert!(completion_script("demo", "elvish", &commands).is_empty());
    }

    #[test]
    fn validation_helpers_report_missing_values() {
        let args = Args::from_values([
            "demo".into(),
            "--output".into(),
            "app".into(),
            "--mode=fast".into(),
        ]);
        assert_eq!(required_value(&args, "--output").as_deref(), Some("app"));
        assert_eq!(required_value(&args, "--mode").as_deref(), Some("fast"));
        assert_eq!(required_value(&args, "--missing"), None);
        assert!(one_of("fast", &["fast", "safe"]));
        assert!(!one_of("slow", &["fast", "safe"]));
        assert!(count_between(2, 1, 3));
        assert!(!count_between(0, 1, 3));
        assert!(ensure(true, "unreachable"));
        assert!(!ensure(false, "value is required"));
    }
}
