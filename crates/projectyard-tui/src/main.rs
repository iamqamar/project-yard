//! Interactive terminal inventory for ProjectYard.

use std::{
    env,
    io::{self, stdout},
    path::PathBuf,
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode},
};
use projectyard_core::ProjectKind;
use projectyard_index::{IndexedProject, ProjectIndex, ScanSummary, default_database_path};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Row, Table, TableState, Wrap},
};

fn main() -> io::Result<()> {
    let database = match parse_database_path(env::args().skip(1).collect()) {
        Ok(path) => path,
        Err(message) => {
            eprintln!("ProjectYard: {message}");
            eprintln!("Usage: projectyard-tui [--database FILE]");
            std::process::exit(2);
        }
    };
    let mut app = App::load(database);
    run_terminal(&mut app)
}

fn parse_database_path(args: Vec<String>) -> Result<PathBuf, String> {
    let mut database = default_database_path().map_err(|error| error.to_string())?;
    let mut position = 0;
    while position < args.len() {
        match args[position].as_str() {
            "--database" => {
                position += 1;
                database = PathBuf::from(
                    args.get(position)
                        .ok_or("--database requires a file path")?,
                );
            }
            "--help" | "-h" => return Err("help requested".to_owned()),
            value => return Err(format!("unknown argument `{value}`")),
        }
        position += 1;
    }
    Ok(database)
}

fn run_terminal(app: &mut App) -> io::Result<()> {
    enable_raw_mode()?;
    let mut output = stdout();
    execute!(output, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(output);
    let mut terminal = Terminal::new(backend)?;
    let outcome = run_app(&mut terminal, app);
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    outcome
}

fn run_app(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, app: &mut App) -> io::Result<()> {
    loop {
        terminal.draw(|frame| draw(frame, app))?;
        if !event::poll(Duration::from_millis(250))? {
            continue;
        }
        if let Event::Key(key) = event::read()? {
            if key.kind == KeyEventKind::Press {
                app.handle_key(key.code);
                if app.should_quit {
                    return Ok(());
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum InputMode {
    Navigate,
    Search,
    TechnologyFilter,
}

#[derive(Debug)]
struct App {
    database: PathBuf,
    projects: Vec<IndexedProject>,
    scan: Option<ScanSummary>,
    table_state: TableState,
    query: String,
    technology_filter: Option<ProjectKind>,
    filter_cursor: usize,
    input_mode: InputMode,
    status: String,
    should_quit: bool,
}

impl App {
    fn load(database: PathBuf) -> Self {
        let mut app = Self {
            database,
            projects: Vec::new(),
            scan: None,
            table_state: TableState::default(),
            query: String::new(),
            technology_filter: None,
            filter_cursor: 0,
            input_mode: InputMode::Navigate,
            status: String::new(),
            should_quit: false,
        };
        app.reload();
        app
    }

    fn reload(&mut self) {
        match ProjectIndex::open(&self.database) {
            Ok(index) => match (index.projects(), index.latest_scan()) {
                (Ok(projects), Ok(scan)) => {
                    self.projects = projects;
                    self.scan = scan;
                    self.status = if self.projects.is_empty() {
                        "No indexed projects yet. Run `projectyard index PATH` first.".to_owned()
                    } else {
                        format!(
                            "Loaded {} projects from {}",
                            self.projects.len(),
                            self.database.display()
                        )
                    };
                }
                (Err(error), _) | (_, Err(error)) => {
                    self.status = format!("Could not read index: {error}");
                }
            },
            Err(error) => self.status = format!("Could not open index: {error}"),
        }
        self.ensure_selection();
    }

    fn filtered_indexes(&self) -> Vec<usize> {
        let needle = self.query.trim().to_lowercase();
        self.projects
            .iter()
            .enumerate()
            .filter(|(_, project)| {
                self.technology_filter
                    .is_none_or(|kind| project.kinds.contains(&kind))
            })
            .filter(|(_, project)| {
                needle.is_empty() || searchable_project(project).contains(&needle)
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn technology_filter_options(&self) -> Vec<Option<ProjectKind>> {
        let mut kinds = self
            .projects
            .iter()
            .flat_map(|project| project.kinds.iter().copied())
            .filter(|kind| is_technology(*kind))
            .collect::<Vec<_>>();
        kinds.sort_unstable();
        kinds.dedup();
        std::iter::once(None)
            .chain(kinds.into_iter().map(Some))
            .collect()
    }

    fn technology_filter_label(&self) -> String {
        self.technology_filter.map_or_else(
            || "All technologies".to_owned(),
            |kind| kind.label().to_owned(),
        )
    }

    fn begin_technology_filter(&mut self) {
        let options = self.technology_filter_options();
        self.filter_cursor = options
            .iter()
            .position(|option| *option == self.technology_filter)
            .unwrap_or(0);
        self.input_mode = InputMode::TechnologyFilter;
    }

    fn move_filter_cursor(&mut self, forward: bool) {
        let length = self.technology_filter_options().len();
        if length == 0 {
            return;
        }
        self.filter_cursor = if forward {
            (self.filter_cursor + 1) % length
        } else if self.filter_cursor == 0 {
            length - 1
        } else {
            self.filter_cursor - 1
        };
    }

    fn apply_technology_filter(&mut self) {
        let options = self.technology_filter_options();
        self.technology_filter = options.get(self.filter_cursor).copied().flatten();
        self.input_mode = InputMode::Navigate;
        self.ensure_selection();
        self.status = format!("Technology filter: {}", self.technology_filter_label());
    }

    fn selected_project(&self) -> Option<&IndexedProject> {
        self.table_state
            .selected()
            .and_then(|visible_index| self.filtered_indexes().get(visible_index).copied())
            .and_then(|project_index| self.projects.get(project_index))
    }

    fn ensure_selection(&mut self) {
        let length = self.filtered_indexes().len();
        match (length, self.table_state.selected()) {
            (0, _) => self.table_state.select(None),
            (_, None) => self.table_state.select(Some(0)),
            (length, Some(selected)) if selected >= length => {
                self.table_state.select(Some(length - 1));
            }
            _ => {}
        }
    }

    fn select_next(&mut self) {
        let length = self.filtered_indexes().len();
        if length == 0 {
            return;
        }
        let next = self
            .table_state
            .selected()
            .map_or(0, |selected| (selected + 1) % length);
        self.table_state.select(Some(next));
    }

    fn select_previous(&mut self) {
        let length = self.filtered_indexes().len();
        if length == 0 {
            return;
        }
        let previous = self.table_state.selected().map_or(0, |selected| {
            if selected == 0 {
                length - 1
            } else {
                selected - 1
            }
        });
        self.table_state.select(Some(previous));
    }

    fn handle_key(&mut self, code: KeyCode) {
        match self.input_mode {
            InputMode::Navigate => match code {
                KeyCode::Char('q') | KeyCode::Esc => self.should_quit = true,
                KeyCode::Char('/') => self.input_mode = InputMode::Search,
                KeyCode::Char('f') => self.begin_technology_filter(),
                KeyCode::Char('j') | KeyCode::Down => self.select_next(),
                KeyCode::Char('k') | KeyCode::Up => self.select_previous(),
                KeyCode::Char('r') => self.reload(),
                KeyCode::Char('o') => self.open_selected_project("folder"),
                KeyCode::Char('z') => self.open_selected_project("zed"),
                _ => {}
            },
            InputMode::Search => match code {
                KeyCode::Esc | KeyCode::Enter => self.input_mode = InputMode::Navigate,
                KeyCode::Backspace => {
                    self.query.pop();
                    self.ensure_selection();
                }
                KeyCode::Char(character) => {
                    self.query.push(character);
                    self.ensure_selection();
                }
                _ => {}
            },
            InputMode::TechnologyFilter => match code {
                KeyCode::Esc => self.input_mode = InputMode::Navigate,
                KeyCode::Char('j') | KeyCode::Down => self.move_filter_cursor(true),
                KeyCode::Char('k') | KeyCode::Up => self.move_filter_cursor(false),
                KeyCode::Enter => self.apply_technology_filter(),
                _ => {}
            },
        }
    }

    fn open_selected_project(&mut self, target: &str) {
        let Some(root) = self.selected_project().map(|project| project.root.clone()) else {
            self.status = "Select a project before opening it.".to_owned();
            return;
        };
        if !root.is_dir() {
            self.status = format!("{} is no longer a directory.", root.display());
            return;
        }

        let result = match target {
            "folder" => Command::new("xdg-open").arg(&root).spawn(),
            "zed" => Command::new("zed").arg(&root).spawn(),
            _ => unreachable!("only known project targets are used"),
        };
        self.status = match result {
            Ok(_) => match target {
                "folder" => format!("Opened {} in your file manager.", root.display()),
                "zed" => format!("Opened {} in Zed.", root.display()),
                _ => unreachable!(),
            },
            Err(error) if target == "zed" => format!(
                "Could not start Zed: {error}. Install Zed's command-line launcher, then try again."
            ),
            Err(error) => format!("Could not open the folder: {error}"),
        };
    }
}

fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Length(4),
            Constraint::Min(10),
            Constraint::Length(2),
        ])
        .split(area);
    draw_header(vertical[0], frame, app);
    draw_search(vertical[1], frame, app);
    draw_workspace(vertical[2], frame, app);
    draw_footer(vertical[3], frame, app);
}

fn draw_header(area: Rect, frame: &mut Frame, app: &App) {
    let project_count = app.projects.len();
    let visible_count = app.filtered_indexes().len();
    let subtitle = app.scan.map_or_else(
        || "No completed scan".to_owned(),
        |summary| {
            format!(
                "{visible_count}/{project_count} projects shown · {} folders checked",
                summary.directories_visited,
            )
        },
    );
    let paragraph = Paragraph::new(vec![
        Line::from(Span::styled(
            "ProjectYard",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(subtitle).style(Style::default().fg(Color::DarkGray)),
    ])
    .block(Block::default().borders(Borders::BOTTOM));
    frame.render_widget(paragraph, area);
}

fn draw_search(area: Rect, frame: &mut Frame, app: &App) {
    let search_active = app.input_mode == InputMode::Search;
    let filter_active = app.input_mode == InputMode::TechnologyFilter;
    let content = if filter_active {
        let options = app.technology_filter_options();
        let selected = options
            .get(app.filter_cursor)
            .copied()
            .flatten()
            .map_or_else(
                || "All technologies".to_owned(),
                |kind| kind.label().to_owned(),
            );
        vec![
            Line::from(format!("Technology: ‹ {selected} ›")),
            Line::from("j/k choose · enter apply · esc cancel")
                .style(Style::default().fg(Color::DarkGray)),
        ]
    } else {
        let search = if search_active {
            format!("{}▏", app.query)
        } else if app.query.is_empty() {
            "all projects".to_owned()
        } else {
            app.query.clone()
        };
        vec![
            Line::from(format!("Search: {search}")),
            Line::from(format!(
                "Technology: {}  ·  / search  ·  f filter",
                app.technology_filter_label()
            ))
            .style(Style::default().fg(Color::DarkGray)),
        ]
    };
    let title = if filter_active {
        " Technology filter "
    } else if search_active {
        " Search — typing "
    } else {
        " Find projects "
    };
    frame.render_widget(
        Paragraph::new(content)
            .style(Style::default().fg(Color::White))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(title)
                    .border_style(if search_active || filter_active {
                        Style::default().fg(Color::Cyan)
                    } else {
                        Style::default()
                    }),
            ),
        area,
    );
}

fn draw_workspace(area: Rect, frame: &mut Frame, app: &mut App) {
    let columns = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
        .split(area);
    draw_projects(columns[0], frame, app);
    draw_details(columns[1], frame, app);
}

fn draw_projects(area: Rect, frame: &mut Frame, app: &mut App) {
    let indexes = app.filtered_indexes();
    if indexes.is_empty() {
        let message = if app.projects.is_empty() {
            "Nothing has been indexed yet.\n\nRun:\nprojectyard index ~/Code"
        } else {
            "No projects match this search and technology filter."
        };
        frame.render_widget(
            Paragraph::new(message)
                .alignment(Alignment::Center)
                .block(Block::default().borders(Borders::ALL).title(" Projects ")),
            area,
        );
        return;
    }
    let rows = indexes
        .iter()
        .filter_map(|index| app.projects.get(*index))
        .map(|project| {
            let name = project
                .root
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or("/");
            let kinds = project
                .kinds
                .iter()
                .map(|kind| kind.label())
                .collect::<Vec<_>>()
                .join(", ");
            Row::new(vec![
                name.to_owned(),
                truncate(&kinds, 24),
                truncate(&project.root.display().to_string(), 38),
            ])
        });
    let table = Table::new(
        rows,
        [
            Constraint::Length(22),
            Constraint::Length(25),
            Constraint::Min(20),
        ],
    )
    .header(
        Row::new(["Project", "Technology", "Location"]).style(Style::default().fg(Color::DarkGray)),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(format!(" Projects ({}) ", indexes.len())),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::Rgb(25, 62, 76))
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol("› ");
    frame.render_stateful_widget(table, area, &mut app.table_state);
}

fn draw_details(area: Rect, frame: &mut Frame, app: &App) {
    let (title, body) = match app.selected_project() {
        Some(project) => {
            let mut body = vec![
                Line::from(Span::styled("Location", Style::default().fg(Color::Cyan))),
                Line::from(project.root.display().to_string()),
                Line::from(""),
                Line::from(Span::styled(
                    "Detected technologies",
                    Style::default().fg(Color::Cyan),
                )),
            ];
            body.push(Line::from(
                project
                    .kinds
                    .iter()
                    .map(|kind| kind.label())
                    .collect::<Vec<_>>()
                    .join(", "),
            ));
            body.extend([
                Line::from(""),
                Line::from(Span::styled(
                    "Primary technology",
                    Style::default().fg(Color::Cyan),
                )),
                Line::from(project.kinds.first().map_or("Other", |kind| kind.label())),
                Line::from(""),
                Line::from(Span::styled(
                    "Measured source",
                    Style::default().fg(Color::Cyan),
                )),
                Line::from(format_bytes(project.source_bytes)),
                Line::from(""),
                Line::from(Span::styled("Indexed", Style::default().fg(Color::Cyan))),
                Line::from(relative_time(project.indexed_unix_seconds)),
                Line::from(""),
                Line::from(Span::styled(
                    "Found markers",
                    Style::default().fg(Color::Cyan),
                )),
            ]);
            body.push(Line::from(project.markers.join(", ")));
            (" Evidence ", body)
        }
        None => (
            " Evidence ",
            vec![Line::from(
                "Select a project to see why ProjectYard found it.",
            )],
        ),
    };
    frame.render_widget(
        Paragraph::new(body)
            .wrap(Wrap { trim: false })
            .block(Block::default().borders(Borders::ALL).title(title)),
        area,
    );
}

fn draw_footer(area: Rect, frame: &mut Frame, app: &App) {
    let controls = match app.input_mode {
        InputMode::Navigate => {
            "j/k or ↑/↓ select · f technology · o folder · z Zed · / search · r reload · q quit"
        }
        InputMode::Search => "type to filter · enter keep search · esc stop searching",
        InputMode::TechnologyFilter => "j/k or ↑/↓ choose · enter apply · esc cancel",
    };
    let line = Line::from(vec![
        Span::styled(controls, Style::default().fg(Color::DarkGray)),
        Span::raw("    "),
        Span::styled(&app.status, Style::default().fg(Color::Gray)),
    ]);
    frame.render_widget(
        Paragraph::new(line).block(Block::default().borders(Borders::TOP)),
        area,
    );
}

fn searchable_project(project: &IndexedProject) -> String {
    let kinds = project
        .kinds
        .iter()
        .map(|kind| kind.label())
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "{} {kinds} {}",
        project.root.display(),
        project.markers.join(" ")
    )
    .to_lowercase()
}

fn truncate(value: &str, maximum: usize) -> String {
    if value.chars().count() <= maximum {
        return value.to_owned();
    }
    let mut shortened: String = value.chars().take(maximum.saturating_sub(1)).collect();
    shortened.push('…');
    shortened
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1_024 {
        return format!("{bytes} B");
    }
    if bytes < 1_048_576 {
        return format!("{:.1} KB", bytes as f64 / 1_024.0);
    }
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

fn relative_time(unix_seconds: i64) -> String {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH + Duration::from_secs(unix_seconds.max(0) as u64))
        .unwrap_or_default();
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        "just now".to_owned()
    } else if seconds < 3_600 {
        format!("{} min ago", seconds / 60)
    } else if seconds < 86_400 {
        format!("{} h ago", seconds / 3_600)
    } else {
        format!("{} d ago", seconds / 86_400)
    }
}

fn is_technology(kind: ProjectKind) -> bool {
    !matches!(
        kind,
        ProjectKind::Cursor
            | ProjectKind::Fleet
            | ProjectKind::Git
            | ProjectKind::JetBrains
            | ProjectKind::VsCode
            | ProjectKind::Zed
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(path: &str, kind: ProjectKind) -> IndexedProject {
        IndexedProject {
            root: PathBuf::from(path),
            kinds: vec![kind],
            markers: vec!["marker".to_owned()],
            source_bytes: 0,
            modified_unix_seconds: None,
            indexed_unix_seconds: 0,
        }
    }

    #[test]
    fn search_matches_project_path_and_technology() {
        let mut app = App {
            database: PathBuf::from("test.sqlite"),
            projects: vec![project("/work/yard", ProjectKind::Cargo)],
            scan: None,
            table_state: TableState::default(),
            query: "rust".to_owned(),
            technology_filter: None,
            filter_cursor: 0,
            input_mode: InputMode::Navigate,
            status: String::new(),
            should_quit: false,
        };
        app.ensure_selection();
        assert_eq!(app.filtered_indexes(), vec![0]);
        app.query = "missing".to_owned();
        app.ensure_selection();
        assert_eq!(app.table_state.selected(), None);
    }

    #[test]
    fn truncate_keeps_short_values_and_marks_long_ones() {
        assert_eq!(truncate("yard", 8), "yard");
        assert_eq!(truncate("projectyard", 8), "project…");
    }

    #[test]
    fn opening_without_a_selection_explains_what_to_do() {
        let mut app = App {
            database: PathBuf::from("test.sqlite"),
            projects: Vec::new(),
            scan: None,
            table_state: TableState::default(),
            query: String::new(),
            technology_filter: None,
            filter_cursor: 0,
            input_mode: InputMode::Navigate,
            status: String::new(),
            should_quit: false,
        };
        app.open_selected_project("folder");
        assert_eq!(app.status, "Select a project before opening it.");
    }

    #[test]
    fn technology_filter_only_keeps_matching_projects() {
        let mut app = App {
            database: PathBuf::from("test.sqlite"),
            projects: vec![
                project("/work/yard", ProjectKind::Cargo),
                project("/work/site", ProjectKind::Node),
            ],
            scan: None,
            table_state: TableState::default(),
            query: String::new(),
            technology_filter: None,
            filter_cursor: 0,
            input_mode: InputMode::Navigate,
            status: String::new(),
            should_quit: false,
        };
        app.technology_filter = Some(ProjectKind::Cargo);
        app.ensure_selection();
        assert_eq!(app.filtered_indexes(), vec![0]);
        assert_eq!(app.technology_filter_label(), "Rust");
    }

    #[test]
    fn default_tui_database_matches_the_shared_desktop_path() {
        assert_eq!(
            parse_database_path(Vec::new()).expect("resolve default database"),
            default_database_path().expect("resolve shared database")
        );
    }
}
