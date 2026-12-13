use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

use projectyard_core::{Project, ScanConfig, Scanner, detect_project};
use projectyard_index::{IndexedProject, ProjectIndex, default_database_path};

fn main() -> ExitCode {
    match run(env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ProjectYard: {message}");
            eprintln!("Run `projectyard help` for usage.");
            ExitCode::from(2)
        }
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    let command = args.first().map(String::as_str).unwrap_or("help");
    match command {
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        "scan" => scan(&args[1..]),
        "index" => index(&args[1..]),
        "detect" => detect(&args[1..]),
        "config" => config(&args[1..]),
        "export" => export(&args[1..]),
        "tui" => launch("projectyard-tui", &args[1..]),
        "gui" => launch_gui(&args[1..]),
        other => Err(format!("unknown command `{other}`")),
    }
}

fn index(args: &[String]) -> Result<(), String> {
    let (database, roots) = parse_index_arguments(args)?;
    let mut index = ProjectIndex::open(&database).map_err(|error| error.to_string())?;
    let settings = index
        .discovery_settings()
        .map_err(|error| error.to_string())?;
    let mut config = ScanConfig::for_roots(roots);
    config
        .excluded_directory_names
        .extend(settings.excluded_directory_names);
    let result = Scanner::new(config).scan();
    let summary = index
        .save_scan(&result)
        .map_err(|error| error.to_string())?;
    println!(
        "Indexed {} projects in {}. Visited {} folders; skipped {} unreadable locations.",
        summary.project_count,
        database.display(),
        summary.directories_visited,
        summary.issue_count,
    );
    Ok(())
}

fn parse_index_arguments(args: &[String]) -> Result<(PathBuf, Vec<PathBuf>), String> {
    let mut database = default_database_path().map_err(|error| error.to_string())?;
    let mut roots = Vec::new();
    let mut position = 0;
    while position < args.len() {
        if args[position] == "--database" {
            position += 1;
            let value = args
                .get(position)
                .ok_or("--database requires a file path")?;
            database = PathBuf::from(value);
        } else {
            roots.push(PathBuf::from(&args[position]));
        }
        position += 1;
    }
    if roots.is_empty() {
        roots.push(env::current_dir().map_err(|error| error.to_string())?);
    }
    Ok((database, roots))
}

fn config(args: &[String]) -> Result<(), String> {
    let path_only = args.iter().any(|argument| argument == "path");
    let database = parse_database_argument(args)?;
    if path_only {
        println!("{}", database.display());
        return Ok(());
    }
    let index = ProjectIndex::open(&database).map_err(|error| error.to_string())?;
    let settings = index
        .discovery_settings()
        .map_err(|error| error.to_string())?;
    println!("Database: {}", database.display());
    println!("Scan mode: {}", settings.scan_mode.as_str());
    println!(
        "Refresh interval: {}",
        settings
            .scan_interval_minutes
            .map_or_else(|| "off".to_owned(), |minutes| format!("{minutes} minutes"))
    );
    print_paths("Saved locations", &settings.scan_locations);
    print_values("Folder exclusions", &settings.excluded_directory_names);
    Ok(())
}

fn export(args: &[String]) -> Result<(), String> {
    let database = parse_database_argument(args)?;
    let index = ProjectIndex::open(&database).map_err(|error| error.to_string())?;
    let projects = index.projects().map_err(|error| error.to_string())?;
    println!("{}", export_json(&database, &projects));
    Ok(())
}

fn parse_database_argument(args: &[String]) -> Result<PathBuf, String> {
    let mut database = default_database_path().map_err(|error| error.to_string())?;
    let mut position = 0;
    while position < args.len() {
        match args[position].as_str() {
            "path" => {}
            "--database" => {
                position += 1;
                database = PathBuf::from(
                    args.get(position)
                        .ok_or("--database requires a file path")?,
                );
            }
            value => return Err(format!("unknown argument `{value}`")),
        }
        position += 1;
    }
    Ok(database)
}

fn print_values<T: std::fmt::Display>(heading: &str, values: &[T]) {
    if values.is_empty() {
        println!("{heading}: none");
        return;
    }
    println!("{heading}:");
    for value in values {
        println!("  - {value}");
    }
}

fn print_paths(heading: &str, values: &[PathBuf]) {
    if values.is_empty() {
        println!("{heading}: none");
        return;
    }
    println!("{heading}:");
    for value in values {
        println!("  - {}", value.display());
    }
}

fn export_json(database: &Path, projects: &[IndexedProject]) -> String {
    let projects = projects
        .iter()
        .map(|project| {
            let kinds = project
                .kinds
                .iter()
                .map(|kind| format!("\"{}\"", kind.label()))
                .collect::<Vec<_>>()
                .join(", ");
            let markers = project
                .markers
                .iter()
                .map(|marker| format!("\"{}\"", escape(marker)))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "    {{\"path\":\"{}\",\"kinds\":[{kinds}],\"markers\":[{markers}],\"sourceBytes\":{},\"indexedUnixSeconds\":{}}}",
                escape(&project.root.display().to_string()),
                project.source_bytes,
                project.indexed_unix_seconds,
            )
        })
        .collect::<Vec<_>>()
        .join(",\n");
    format!(
        "{{\n  \"database\": \"{}\",\n  \"projects\": [\n{projects}\n  ]\n}}",
        escape(&database.display().to_string()),
    )
}

fn launch(program: &str, arguments: &[String]) -> Result<(), String> {
    let status = Command::new(program)
        .args(arguments)
        .status()
        .map_err(|error| {
            format!("could not start {program}: {error}. Ensure it is installed and on PATH.")
        })?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with {status}"))
    }
}

fn launch_gui(arguments: &[String]) -> Result<(), String> {
    if !arguments.is_empty() {
        return Err("projectyard gui does not accept arguments".to_owned());
    }
    launch("projectyard-desktop", arguments)
}

fn scan(args: &[String]) -> Result<(), String> {
    let json = args.iter().any(|argument| argument == "--json");
    let roots: Vec<PathBuf> = args
        .iter()
        .filter(|argument| argument.as_str() != "--json")
        .map(PathBuf::from)
        .collect();
    let roots = if roots.is_empty() {
        vec![env::current_dir().map_err(|error| error.to_string())?]
    } else {
        roots
    };
    let result = Scanner::new(ScanConfig::for_roots(roots)).scan();
    if json {
        print_json(&result.projects);
    } else {
        println!(
            "Found {} projects after visiting {} folders.\n",
            result.projects.len(),
            result.directories_visited
        );
        for project in &result.projects {
            print_project(project);
        }
        if !result.issues.is_empty() {
            println!("Skipped {} unreadable locations.", result.issues.len());
        }
    }
    Ok(())
}

fn detect(args: &[String]) -> Result<(), String> {
    let path = args.first().ok_or("detect requires a project directory")?;
    match detect_project(&PathBuf::from(path)) {
        Some(project) => {
            print_project(&project);
            Ok(())
        }
        None => Err(format!("no recognized markers in {path}")),
    }
}

fn print_project(project: &Project) {
    let kinds = project
        .kinds
        .iter()
        .map(|kind| kind.label())
        .collect::<Vec<_>>()
        .join(", ");
    let evidence = project
        .evidence
        .iter()
        .map(|item| item.marker.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    println!(
        "{}\n  {kinds}\n  detected by: {evidence}\n",
        project.root.display()
    );
}

fn print_json(projects: &[Project]) {
    println!("[");
    for (index, project) in projects.iter().enumerate() {
        let kinds = project
            .kinds
            .iter()
            .map(|kind| format!("\"{}\"", kind.label()))
            .collect::<Vec<_>>()
            .join(", ");
        let evidence = project
            .evidence
            .iter()
            .map(|item| format!("\"{}\"", escape(&item.marker)))
            .collect::<Vec<_>>()
            .join(", ");
        let suffix = if index + 1 == projects.len() { "" } else { "," };
        println!(
            "  {{\"path\":\"{}\",\"kinds\":[{kinds}],\"evidence\":[{evidence}]}}{suffix}",
            escape(&project.root.display().to_string())
        );
    }
    println!("]");
}

fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn print_help() {
    println!(
        "ProjectYard — local project discovery\n\nUsage:\n  projectyard scan [PATH ...] [--json]\n  projectyard index [PATH ...] [--database FILE]\n  projectyard detect PATH\n  projectyard config [path] [--database FILE]\n  projectyard export [--database FILE]\n  projectyard tui [--database FILE]\n  projectyard gui\n\n`index`, `config`, `export`, and `projectyard-tui` share ProjectYard's local desktop database by default.\nAll scans are local; ProjectYard sends no telemetry."
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use projectyard_core::ProjectKind;

    #[test]
    fn custom_database_overrides_the_shared_default() {
        let arguments = vec!["--database".to_owned(), "/tmp/custom.sqlite".to_owned()];
        assert_eq!(
            parse_database_argument(&arguments).expect("parse custom database"),
            PathBuf::from("/tmp/custom.sqlite")
        );
    }

    #[test]
    fn export_contains_project_measurements() {
        let projects = vec![IndexedProject {
            root: PathBuf::from("/work/yard"),
            kinds: vec![ProjectKind::Cargo],
            markers: vec!["Cargo.toml".to_owned()],
            source_bytes: 73,
            modified_unix_seconds: None,
            indexed_unix_seconds: 42,
        }];
        let export = export_json(Path::new("/tmp/projectyard.sqlite"), &projects);
        assert!(export.contains("\"sourceBytes\":73"));
        assert!(export.contains("\"Rust\""));
        assert!(export.contains("/work/yard"));
    }
}
