use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, Paragraph, StatefulWidget, Wrap,
};
use unicode_width::UnicodeWidthStr;

use crate::app::{
    App, CopyPlan, DeletePlan, FileSession, HostAvailability, HostField, HostFormMode,
    NamePromptKind, Screen, TransferJob, TransferJobStatus,
};
use crate::browser::{self, Entry, Pane};
use crate::history::{HostStats, format_last_opened};
use crate::ssh_config::HostEntry;

pub fn render(frame: &mut Frame, app: &mut App) {
    match app.screen {
        Screen::Hosts | Screen::DeleteHost => render_hosts(frame, app),
        Screen::Files => render_files(frame, app),
        Screen::HostForm => render_form(frame, app),
        Screen::PasswordPrompt => render_password(frame, app),
        Screen::PathPrompt => render_path_prompt(frame, app),
        Screen::SearchPrompt => render_search_prompt(frame, app),
        Screen::PathList => render_path_list(frame, app),
        Screen::NamePrompt => render_name_prompt(frame, app),
        Screen::TransferJobs => render_transfer_jobs(frame, app),
    }
}

/// Below this width, side-by-side file panes leave too little room for names.
const MIN_SIDE_BY_SIDE_WIDTH: u16 = 80;
/// Stacking panes needs enough rows to keep both of them useful.
const MIN_STACKED_HEIGHT: u16 = 18;
/// Rows the host details panel needs to show everything, borders included.
const HOST_DETAILS_HEIGHT: u16 = 17;
/// File names get at least this many columns before the modified column is dropped.
const MIN_FILE_NAME_WIDTH: usize = 14;

const HOST_HINTS: &[(&str, &str)] = &[
    ("Enter", "password/open"),
    ("n", "new"),
    ("e", "edit"),
    ("p", "set password"),
    ("d", "delete"),
    ("r", "reload"),
    ("q", "quit"),
];

/// File-screen key hints, one row each in the side-by-side layout.
const FILE_HINT_ROWS: [&[(&str, &str)]; 2] = [
    &[
        ("Enter", "open/copy"),
        ("Tab", "switch"),
        ("Space/m", "select"),
        ("a/^A", "all"),
        (".", "hidden"),
        ("s", "sort"),
        ("r", "refresh"),
        ("cc", "copy path"),
    ],
    &[
        ("g", "goto"),
        ("f", "find"),
        ("n", "mkdir"),
        ("e", "rename"),
        ("x", "delete"),
        ("b", "mark"),
        ("B/o", "paths"),
        ("t", "jobs"),
        ("p", "password"),
        ("q", "back/quit"),
    ],
];

/// The same hints for the stacked layout, most useful first: rows that do not
/// fit are dropped.
const STACKED_FILE_HINTS: &[(&str, &str)] = &[
    ("Enter", "open/copy"),
    ("Tab", "switch"),
    ("Space/m", "select"),
    ("a/^A", "all"),
    ("g", "goto"),
    ("f", "find"),
    ("x", "delete"),
    ("t", "jobs"),
    ("q", "back/quit"),
    ("cc", "copy path"),
    ("r", "refresh"),
    ("s", "sort"),
    (".", "hidden"),
    ("n", "mkdir"),
    ("e", "rename"),
    ("b", "mark"),
    ("B/o", "paths"),
    ("p", "password"),
];

/// Whether to stack panes vertically. Terminal cells are about twice as tall
/// as they are wide, so a window with `2 * rows > cols` is taller than wide on
/// screen; narrow windows stack too, as long as they have the rows for it.
fn is_portrait(area: Rect) -> bool {
    area.height >= MIN_STACKED_HEIGHT
        && (area.width < MIN_SIDE_BY_SIDE_WIDTH
            || u32::from(area.height) * 2 > u32::from(area.width))
}

/// How many key-hint rows the stacked layout spends; taller windows afford more.
fn stacked_hint_rows(height: u16) -> usize {
    usize::from(height / 8).clamp(1, 4)
}

struct HostsLayout {
    header: Rect,
    list: Rect,
    details: Rect,
    footer: Rect,
}

fn hosts_layout(area: Rect, footer_height: u16, portrait: bool) -> HostsLayout {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(footer_height),
    ])
    .areas(area);
    let [list, details] = if portrait {
        let details_height = HOST_DETAILS_HEIGHT.min(body.height / 2);
        Layout::vertical([Constraint::Min(3), Constraint::Length(details_height)]).areas(body)
    } else {
        Layout::horizontal([Constraint::Min(48), Constraint::Length(34)]).areas(body)
    };
    HostsLayout {
        header,
        list,
        details,
        footer,
    }
}

struct FilesLayout {
    header: Rect,
    local: Rect,
    remote: Rect,
    footer: Rect,
}

fn files_layout(area: Rect, footer_height: u16, portrait: bool) -> FilesLayout {
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(footer_height),
    ])
    .areas(area);
    let halves = [Constraint::Percentage(50), Constraint::Percentage(50)];
    let [local, remote] = if portrait {
        Layout::vertical(halves).areas(body)
    } else {
        Layout::horizontal(halves).areas(body)
    };
    FilesLayout {
        header,
        local,
        remote,
        footer,
    }
}

fn render_hosts(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let portrait = is_portrait(area);
    let hints = if portrait {
        let mut lines = hint_lines(HOST_HINTS, usize::from(area.width));
        lines.truncate(stacked_hint_rows(area.height));
        lines
    } else {
        hint_lines(HOST_HINTS, usize::MAX)
    };
    let footer_height = if portrait { hints.len() as u16 + 1 } else { 3 };
    let layout = hosts_layout(area, footer_height, portrait);

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("sft", brand_style()),
            Span::styled("  ssh file transfer", dim_style()),
            Span::styled("  config ", label_style()),
            Span::styled(app.ssh_config.path.display().to_string(), dim_style()),
        ])),
        layout.header,
    );

    let hosts = app.ssh_config.hosts().to_vec();
    let availability = app.availability.clone();
    render_host_list(
        frame,
        layout.list,
        &hosts,
        &availability,
        &mut app.host_state,
    );
    let selected = app
        .host_state
        .selected()
        .and_then(|idx| hosts.get(idx))
        .cloned();
    let stats = app.selected_host_stats();
    render_host_sidebar(
        frame,
        layout.details,
        selected.as_ref(),
        &stats,
        &availability,
    );
    render_host_footer(frame, app, hints, layout.footer);

    if app.screen == Screen::DeleteHost {
        render_delete_confirm(frame, app, area);
    }
}

fn render_host_list(
    frame: &mut Frame,
    area: Rect,
    hosts: &[HostEntry],
    availability: &std::collections::HashMap<String, HostAvailability>,
    state: &mut ratatui::widgets::ListState,
) {
    let block = panel_block(format!(" SSH Hosts  {} ", hosts.len()), true);

    if hosts.is_empty() {
        let lines = vec![
            Line::from("No concrete Host entries found."),
            Line::from(""),
            Line::from(vec![
                key("n"),
                Span::raw(" add a host, or "),
                key("q"),
                Span::raw(" quit"),
            ]),
        ];
        frame.render_widget(Paragraph::new(lines).block(block), area);
        return;
    }

    let width = area.width.saturating_sub(2) as usize;
    let items = hosts
        .iter()
        .map(|host| {
            let endpoint = format_endpoint(host);
            let readonly = if host.editable() { "" } else { " read-only" };
            let alias_width = 20usize.min(width / 3).max(10);
            let status_width = 3;
            let endpoint_width = width.saturating_sub(alias_width + status_width + 14);
            let status = *availability
                .get(&host.alias)
                .unwrap_or(&HostAvailability::Unknown);
            let (status_text, status_style) = availability_marker(status);
            ListItem::new(Line::from(vec![
                Span::styled(
                    pad_right(&truncate(&host.alias, alias_width), alias_width),
                    text_strong_style(),
                ),
                Span::raw("  "),
                Span::styled(
                    pad_right(&truncate(&endpoint, endpoint_width), endpoint_width),
                    dim_style(),
                ),
                Span::raw(" "),
                Span::styled(pad_right(status_text, status_width), status_style),
                Span::styled(readonly.to_string(), warning_style()),
            ]))
        })
        .collect::<Vec<_>>();

    let list = List::new(items)
        .block(block)
        .highlight_symbol("> ")
        .highlight_style(selection_style());
    StatefulWidget::render(list, area, frame.buffer_mut(), state);
}

fn render_host_sidebar(
    frame: &mut Frame,
    area: Rect,
    host: Option<&HostEntry>,
    stats: &HostStats,
    availability: &std::collections::HashMap<String, HostAvailability>,
) {
    let block = panel_block(" Host Details ", false);

    let Some(host) = host else {
        frame.render_widget(Paragraph::new("No host selected.").block(block), area);
        return;
    };

    let status = *availability
        .get(&host.alias)
        .unwrap_or(&HostAvailability::Unknown);
    let (marker, marker_style) = availability_marker(status);
    let status_label = availability_label(status);
    let status_label_style = availability_text_style(status);
    let chart_width = area.width.saturating_sub(4) as usize;

    let mut lines = vec![
        Line::from(vec![
            Span::styled(marker.to_string(), marker_style),
            Span::raw(" "),
            Span::styled(status_label.clone(), status_label_style),
        ]),
        Line::from(""),
        detail_line("Host", &host.alias),
        detail_line("HostName", host.hostname.as_deref().unwrap_or("-")),
        detail_line("User", host.user.as_deref().unwrap_or("-")),
        detail_line("Port", host.port.as_deref().unwrap_or("22")),
        detail_line("Identity", host.identity_file.as_deref().unwrap_or("-")),
        detail_line("Network", &status_label),
        Line::from(""),
        detail_line("Logins", &stats.opens.to_string()),
        detail_line("Last", &format_last_opened(stats.last_opened)),
    ];

    if chart_width >= 10 {
        let chart_lines = login_activity_chart(&stats.timestamps, chart_width, now_epoch());
        if !chart_lines.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled("Activity", label_style())));
            lines.extend(chart_lines);
        }
    }

    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: true }).block(block),
        area,
    );
}

fn render_host_footer(frame: &mut Frame, app: &App, hints: Vec<Line<'static>>, area: Rect) {
    let mut lines = hints;
    lines.push(Line::from(Span::styled(
        app.message.clone().unwrap_or_default(),
        message_style(),
    )));
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_password(frame: &mut Frame, app: &mut App) {
    let return_to = app
        .password_prompt
        .as_ref()
        .map(|prompt| prompt.return_to)
        .unwrap_or(Screen::Hosts);

    match return_to {
        Screen::Files => render_files(frame, app),
        _ => render_hosts(frame, app),
    }

    let area = frame.area();
    let Some(prompt) = app.password_prompt.as_ref() else {
        return;
    };
    let width = modal_width(area, 62);
    let inner = usize::from(width.saturating_sub(2));
    let masked = "•".repeat(prompt.input.chars().count());
    let action = if prompt.open_after_save {
        "open"
    } else {
        "apply"
    };
    let empty_action = if prompt.open_after_save {
        "use key/agent"
    } else {
        "clear"
    };

    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("Host  "),
            Span::styled(prompt.host.clone(), accent_warm_style()),
        ]),
        Line::from(vec![
            Span::raw(format!("{:<10}", "Password")),
            Span::styled(masked, accent_style()),
        ]),
        Line::from(""),
    ];
    lines.extend(wrap_text(
        "Stored only for this sft process. Leave blank to use key/agent.",
        dim_style(),
        inner,
    ));
    lines.extend(hint_lines(
        &[
            ("Enter", action),
            ("Esc", "cancel"),
            ("empty Enter", empty_action),
        ],
        inner,
    ));

    let rect = centered_rect(area, width, lines.len() as u16 + 2);
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(modal_block(" Password ")), rect);
}

fn render_path_prompt(frame: &mut Frame, app: &mut App) {
    render_files(frame, app);

    let area = frame.area();
    let Some(prompt) = app.path_prompt.as_ref() else {
        return;
    };
    let width = modal_width(area, 74);
    let value_width = usize::from(width.saturating_sub(13));

    let pane = prompt.pane.label();
    let value = if prompt.input.is_empty() {
        ""
    } else {
        &prompt.input
    };
    let completion_state = if prompt.completing {
        "completing..."
    } else {
        ""
    };
    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("Pane     "),
            Span::styled(pane, accent_warm_style()),
            Span::raw("  "),
            Span::styled(completion_state, dim_style()),
        ]),
        Line::from(vec![
            Span::raw("Current  "),
            Span::styled(truncate(&prompt.current, value_width), dim_style()),
        ]),
        Line::from(vec![
            Span::raw("Path     "),
            Span::styled(truncate_start(value, value_width), accent_style()),
        ]),
    ];

    if !prompt.completions.is_empty() {
        let total = prompt.completions.len();
        let selected = prompt.completion_selected.min(total.saturating_sub(1));
        let limit = 6usize;
        let start = if total <= limit {
            0
        } else {
            selected.saturating_sub(limit - 1).min(total - limit)
        };
        for (idx, candidate) in prompt
            .completions
            .iter()
            .enumerate()
            .skip(start)
            .take(limit)
        {
            let is_selected = idx == selected;
            let marker = if is_selected { ">" } else { " " };
            let style = if is_selected {
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                dim_style()
            };
            lines.push(Line::from(vec![
                Span::raw("       "),
                Span::styled(format!("{marker} "), style),
                Span::styled(truncate(candidate, value_width), style),
            ]));
        }
    }

    lines.push(Line::from(""));
    lines.extend(hint_lines(
        &[
            ("Tab", "complete"),
            ("Up/Down", "select"),
            ("Enter", "jump"),
            ("Esc", "cancel"),
        ],
        usize::from(width.saturating_sub(2)),
    ));

    let rect = centered_rect(area, width, lines.len() as u16 + 2);
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(modal_block(" Go To ")), rect);
}

fn render_search_prompt(frame: &mut Frame, app: &mut App) {
    render_files(frame, app);

    let area = frame.area();
    let rect = centered_rect(area, 64, 7);
    frame.render_widget(Clear, rect);

    let Some(prompt) = app.search_prompt.as_ref() else {
        return;
    };
    let count = app
        .file
        .as_ref()
        .map(|file| match prompt.pane {
            Pane::Local => browser::filter_entries(&file.local_entries, &prompt.input).len(),
            Pane::Remote => browser::filter_entries(&file.remote_entries, &prompt.input).len(),
        })
        .unwrap_or(0);
    let lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("Pane    "),
            Span::styled(prompt.pane.label(), accent_warm_style()),
            Span::raw("  "),
            Span::styled(format!("{count} matches"), dim_style()),
        ]),
        Line::from(vec![
            Span::raw("Find    "),
            Span::styled(
                truncate_start(&prompt.input, usize::from(rect.width.saturating_sub(10))),
                accent_style(),
            ),
        ]),
        Line::from(""),
        Line::from(vec![
            key("Enter"),
            Span::raw(" keep  "),
            key("Esc"),
            Span::raw(" cancel  "),
            key("^U"),
            Span::raw(" clear"),
        ]),
    ];

    frame.render_widget(Paragraph::new(lines).block(modal_block(" Find ")), rect);
}

fn render_path_list(frame: &mut Frame, app: &mut App) {
    render_files(frame, app);

    let area = frame.area();
    let Some(file) = app.file.as_ref() else {
        return;
    };
    let pane = file.active;
    let entries = app.active_path_entries();
    let rect = centered_rect(area, 76, 18);
    frame.render_widget(Clear, rect);

    let items = entries
        .iter()
        .map(|entry| {
            let mark = if entry.pinned { "*" } else { " " };
            let age = browser::format_relative_time(entry.last_used);
            ListItem::new(Line::from(vec![
                Span::styled(format!(" {mark} "), accent_warm_style()),
                Span::styled(
                    truncate(&entry.path, rect.width.saturating_sub(20) as usize),
                    text_style(),
                ),
                Span::raw(" "),
                Span::styled(age, dim_style()),
            ]))
        })
        .collect::<Vec<_>>();

    let list = List::new(items)
        .block(modal_block(format!(" {} Paths ", pane.label())))
        .highlight_symbol("> ")
        .highlight_style(selection_style());
    StatefulWidget::render(list, rect, frame.buffer_mut(), &mut app.path_state);

    let help = Rect::new(
        rect.x + 2,
        rect.y + rect.height.saturating_sub(2),
        rect.width.saturating_sub(4),
        1,
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            key("Enter"),
            Span::raw(" jump  "),
            key("b"),
            Span::raw(" bookmark  "),
            key("Esc"),
            Span::raw(" close"),
        ])),
        help,
    );
}

fn render_name_prompt(frame: &mut Frame, app: &mut App) {
    render_files(frame, app);

    let area = frame.area();
    let rect = centered_rect(area, 62, 8);
    frame.render_widget(Clear, rect);

    let Some(prompt) = app.name_prompt.as_ref() else {
        return;
    };
    let (title, label, context) = match &prompt.kind {
        NamePromptKind::Mkdir => (" New Directory ", "Name", String::new()),
        NamePromptKind::Rename { old_name } => (" Rename ", "New name", old_name.clone()),
    };

    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("Pane     "),
            Span::styled(prompt.pane.label(), accent_warm_style()),
        ]),
    ];
    if !context.is_empty() {
        lines.push(Line::from(vec![
            Span::raw("Current  "),
            Span::styled(
                truncate(&context, rect.width.saturating_sub(13) as usize),
                dim_style(),
            ),
        ]));
    }
    lines.push(Line::from(vec![
        Span::raw(format!("{label:<9}")),
        Span::styled(
            truncate_start(&prompt.input, usize::from(rect.width.saturating_sub(12))),
            accent_style(),
        ),
    ]));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        key("Enter"),
        Span::raw(" apply  "),
        key("Esc"),
        Span::raw(" cancel"),
    ]));

    frame.render_widget(Paragraph::new(lines).block(modal_block(title)), rect);
}

fn render_transfer_jobs(frame: &mut Frame, app: &mut App) {
    render_files(frame, app);

    let area = frame.area();
    let rect = centered_rect(area, 82, 20);
    frame.render_widget(Clear, rect);

    let items = app
        .transfer_jobs
        .iter()
        .map(|job| {
            let (status, style) = transfer_status(job.status);
            let finished = job.finished_at.unwrap_or_else(now_epoch);
            let duration = finished.saturating_sub(job.started_at);
            let names = if job.names.len() == 1 {
                job.names[0].clone()
            } else {
                format!("{} items", job.names.len())
            };
            let detail = match job.status {
                TransferJobStatus::Failed => job.error.as_deref().unwrap_or("failed").to_string(),
                _ => match &job.note {
                    Some(note) => note.clone(),
                    None => format!(
                        "{} -> {}",
                        truncate(&job.local_path, 20),
                        truncate(&job.remote_path, 20)
                    ),
                },
            };
            ListItem::new(vec![
                Line::from(vec![
                    Span::styled(format!("{:<7}", status), style),
                    Span::raw(" "),
                    Span::styled(job.direction.label(), accent_warm_style()),
                    Span::raw(format!("  {}  ", format_duration(duration))),
                    Span::styled(job.host.clone(), dim_style()),
                ]),
                Line::from(vec![
                    Span::raw("  "),
                    Span::styled(
                        truncate(&names, rect.width.saturating_sub(8) as usize),
                        Style::default().fg(Color::White),
                    ),
                ]),
                transfer_progress_line(job, rect.width.saturating_sub(8) as usize),
                Line::from(vec![
                    Span::raw("  "),
                    Span::styled(
                        truncate(&detail, rect.width.saturating_sub(8) as usize),
                        dim_style(),
                    ),
                ]),
            ])
        })
        .collect::<Vec<_>>();

    let list = List::new(items)
        .block(modal_block(" Transfers "))
        .highlight_symbol("> ")
        .highlight_style(selection_style());
    StatefulWidget::render(list, rect, frame.buffer_mut(), &mut app.transfer_state);

    let help = Rect::new(
        rect.x + 2,
        rect.y + rect.height.saturating_sub(2),
        rect.width.saturating_sub(4),
        1,
    );
    // The help row is a single line: shorten a label before dropping hints.
    let help_hints = |clear| [("j/k", "move"), ("c", clear), ("t/Esc", "close")];
    let mut help_line = hint_lines(&help_hints("clear finished"), usize::MAX);
    if help_line.iter().map(Line::width).sum::<usize>() > usize::from(help.width) {
        help_line = hint_lines(&help_hints("clear"), usize::MAX);
    }
    frame.render_widget(Paragraph::new(help_line), help);
}

fn render_form(frame: &mut Frame, app: &mut App) {
    render_hosts(frame, app);

    let area = frame.area();
    let rect = centered_rect(area, 72, 13);
    frame.render_widget(Clear, rect);

    let Some(form) = app.form.as_ref() else {
        return;
    };
    let title = match form.mode {
        HostFormMode::Add => " New Host ",
        HostFormMode::Edit => " Edit Host ",
    };

    let mut lines = Vec::new();
    lines.push(Line::from(""));
    for field in HostField::ALL {
        let active = field == form.field;
        let marker = if active { ">" } else { " " };
        let style = if active {
            accent_strong_style()
        } else {
            text_style()
        };
        lines.push(Line::from(vec![
            Span::styled(marker, style),
            Span::raw(" "),
            Span::styled(format!("{:<12}", field.label()), label_style()),
            Span::styled(form.value(field).to_string(), style),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        key("Enter"),
        Span::raw(" save  "),
        key("Tab"),
        Span::raw(" next field  "),
        key("Esc"),
        Span::raw(" cancel"),
    ]));
    lines.push(Line::from(Span::styled(
        app.message.clone().unwrap_or_default(),
        message_style(),
    )));

    frame.render_widget(Paragraph::new(lines).block(modal_block(title)), rect);
}

fn render_delete_confirm(frame: &mut Frame, app: &App, area: Rect) {
    let selected = app
        .host_state
        .selected()
        .and_then(|idx| app.ssh_config.hosts().get(idx))
        .map(|host| host.alias.as_str())
        .unwrap_or("");

    let rect = centered_rect(area, 48, 7);
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(""),
            Line::from(vec![
                Span::raw("Delete Host "),
                Span::styled(selected.to_string(), accent_warm_style()),
                Span::raw("?"),
            ]),
            Line::from(""),
            Line::from(vec![
                key("y/Enter"),
                Span::raw(" delete  "),
                key("n/Esc"),
                Span::raw(" cancel"),
            ]),
        ])
        .block(modal_block(" Confirm ")),
        rect,
    );
}

fn render_files(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let active_transfer_job = app.active_transfer_job().cloned();
    let Some(file) = app.file.as_mut() else {
        frame.render_widget(Paragraph::new("No host open."), area);
        return;
    };

    let portrait = is_portrait(area);
    let hints = if portrait {
        let mut lines = hint_lines(STACKED_FILE_HINTS, usize::from(area.width));
        lines.truncate(stacked_hint_rows(area.height));
        lines
    } else {
        FILE_HINT_ROWS
            .iter()
            .flat_map(|row| hint_lines(row, usize::MAX))
            .collect()
    };
    let layout = files_layout(area, hints.len() as u16 + 1, portrait);

    render_file_header(frame, file, layout.header);

    let local_entries = browser::filter_entries(&file.local_entries, &file.local_filter);
    let remote_entries = browser::filter_entries(&file.remote_entries, &file.remote_filter);
    let local_title = pane_title(
        "Local",
        "",
        &file.local_path.display().to_string(),
        &file.local_filter,
        local_entries.len(),
        usize::from(layout.local.width.saturating_sub(4)),
    );
    render_pane(
        frame,
        layout.local,
        &local_title,
        &local_entries,
        &file.local_selected,
        file.local_error.as_deref(),
        false,
        file.active == Pane::Local,
        &mut file.local_state,
    );

    let remote_title = pane_title(
        "Remote",
        &format!("{}:", file.connection.host),
        &file.remote_path,
        &file.remote_filter,
        remote_entries.len(),
        usize::from(layout.remote.width.saturating_sub(4)),
    );
    render_pane(
        frame,
        layout.remote,
        &remote_title,
        &remote_entries,
        &file.remote_selected,
        file.remote_error.as_deref(),
        file.remote_loading,
        file.active == Pane::Remote,
        &mut file.remote_state,
    );

    render_file_footer(frame, app.message.as_deref(), file, hints, layout.footer);

    if let Some(plan) = file.confirm.as_ref() {
        render_copy_confirm(frame, file, plan, area);
    }

    if let Some(plan) = file.delete_confirm.as_ref() {
        render_file_delete_confirm(frame, plan, area);
    }

    if let Some(label) = file.transferring.as_deref() {
        render_transfer(frame, label, active_transfer_job.as_ref(), area);
    }
}

fn render_file_header(frame: &mut Frame, file: &FileSession, area: Rect) {
    let active = format!("{} pane", file.active.label());
    let text = Line::from(vec![
        Span::styled("sft", brand_style()),
        Span::styled("  ", dim_style()),
        Span::styled(file.connection.host.clone(), accent_style()),
        Span::styled("  ", dim_style()),
        Span::styled(active, accent_warm_style()),
        Span::styled(
            format!(
                "  sort:{}  hidden:{}",
                file.sort.label(),
                if file.show_hidden { "on" } else { "off" }
            ),
            dim_style(),
        ),
    ]);
    frame.render_widget(Paragraph::new(text), area);
}

#[allow(clippy::too_many_arguments)]
fn render_pane(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    entries: &[Entry],
    selected: &HashSet<String>,
    error: Option<&str>,
    loading: bool,
    active: bool,
    state: &mut ratatui::widgets::ListState,
) {
    let block = panel_block(
        truncate(title, area.width.saturating_sub(4) as usize),
        active,
    );

    if loading {
        let paragraph = Paragraph::new(Line::from(Span::styled(
            "Loading remote directory ...",
            dim_style(),
        )))
        .alignment(Alignment::Center)
        .block(block);
        frame.render_widget(paragraph, area);
        return;
    }

    if let Some(error) = error {
        let paragraph = Paragraph::new(error.to_string())
            .style(danger_style())
            .wrap(Wrap { trim: true })
            .block(block);
        frame.render_widget(paragraph, area);
        return;
    }

    let items = file_items(entries, selected, area.width.saturating_sub(2) as usize);
    let list = List::new(items)
        .block(block)
        .highlight_symbol("> ")
        .highlight_style(selection_style());
    StatefulWidget::render(list, area, frame.buffer_mut(), state);
}

fn file_items<'a>(
    entries: &[Entry],
    selected: &HashSet<String>,
    width: usize,
) -> Vec<ListItem<'a>> {
    let mut items = Vec::with_capacity(entries.len() + 1);
    items.push(ListItem::new(Line::from(Span::styled(
        "  ../",
        dim_style(),
    ))));

    if entries.is_empty() {
        items.push(ListItem::new(Line::from(Span::styled(
            "  (empty)",
            dim_style(),
        ))));
        return items;
    }

    let size_width = 10;
    // Narrow panes drop the modified column so names stay readable.
    let show_modified = width >= size_width + 7 + 5 + MIN_FILE_NAME_WIDTH;
    let date_width = if show_modified { 7 } else { 0 };
    let name_width = width.saturating_sub(size_width + date_width + 5);

    for entry in entries {
        let mark = if selected.contains(&entry.name) {
            "*"
        } else {
            " "
        };
        let name = if entry.is_dir {
            format!("{}/", entry.name)
        } else {
            entry.name.clone()
        };
        let name = truncate(&name, name_width);
        let name_padding = name_width.saturating_sub(name.width());
        let size = entry
            .size
            .map(browser::format_size)
            .unwrap_or_else(|| String::from(""));
        let name_style = if entry.is_dir {
            accent_strong_style()
        } else if selected.contains(&entry.name) {
            accent_warm_style()
        } else {
            text_style()
        };

        let mut spans = vec![
            Span::styled(
                format!(" {mark} "),
                if selected.contains(&entry.name) {
                    accent_warm_style().add_modifier(Modifier::BOLD)
                } else {
                    dim_style()
                },
            ),
            Span::styled(name, name_style),
            Span::raw(" ".repeat(name_padding)),
            Span::styled(format!("{size:>9} "), dim_style()),
        ];
        if show_modified {
            let modified = entry
                .modified
                .map(browser::format_relative_time)
                .unwrap_or_default();
            spans.push(Span::styled(format!("{modified:>6} "), dim_style()));
        }
        items.push(ListItem::new(Line::from(spans)));
    }

    items
}

fn render_file_footer(
    frame: &mut Frame,
    message: Option<&str>,
    file: &FileSession,
    hints: Vec<Line<'static>>,
    area: Rect,
) {
    let selected = match file.active {
        Pane::Local => file.local_selected.len(),
        Pane::Remote => file.remote_selected.len(),
    };
    let mut lines = hints;

    let selected_label = format!("{} selected", selected);
    let status = message.unwrap_or(if selected > 0 { "selection active" } else { "" });
    let status_width = (area.width as usize).saturating_sub(selected_label.width() + 2);
    lines.push(Line::from(vec![
        Span::styled(selected_label, accent_warm_style()),
        Span::raw("  "),
        Span::styled(truncate(status, status_width), message_style()),
    ]));

    frame.render_widget(Paragraph::new(lines), area);
}

fn render_copy_confirm(frame: &mut Frame, file: &FileSession, plan: &CopyPlan, area: Rect) {
    let direction = match plan.source {
        Pane::Local => "upload to remote",
        Pane::Remote => "download to local",
    };
    let width = modal_width(area, 62);
    let inner = usize::from(width.saturating_sub(2));
    let destination = match plan.source {
        Pane::Local => {
            let host = format!("{}:", file.connection.host);
            let room = inner.saturating_sub(host.width());
            format!("{host}{}", truncate_start(&file.remote_path, room))
        }
        Pane::Remote => truncate_start(&file.local_path.display().to_string(), inner),
    };

    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!("Copy {} item(s) - {direction}", plan.names.len()),
        text_strong_style(),
    )));
    lines.push(Line::from(Span::styled(destination, dim_style())));
    lines.push(Line::from(""));
    lines.extend(name_list_lines(&plan.names, inner));
    lines.push(Line::from(""));
    lines.extend(hint_lines(
        &[("y/Enter", "copy"), ("n/Esc", "cancel")],
        inner,
    ));

    let rect = centered_rect(area, width, (lines.len() + 2) as u16);
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(modal_block(" Confirm ")), rect);
}

fn render_file_delete_confirm(frame: &mut Frame, plan: &DeletePlan, area: Rect) {
    let target = match plan.pane {
        Pane::Local => "local",
        Pane::Remote => "remote",
    };
    let width = modal_width(area, 62);
    let inner = usize::from(width.saturating_sub(2));

    let mut lines = Vec::new();
    lines.push(Line::from(Span::styled(
        format!("Delete {} {target} item(s)", plan.names.len()),
        danger_style().add_modifier(Modifier::BOLD),
    )));
    if plan.has_dirs {
        lines.extend(wrap_text(
            "Includes directories; delete is recursive.",
            warning_style(),
            inner,
        ));
    }
    lines.push(Line::from(""));
    lines.extend(name_list_lines(&plan.names, inner));
    lines.push(Line::from(""));
    lines.extend(hint_lines(
        &[("y/Enter", "delete"), ("n/Esc", "cancel")],
        inner,
    ));

    let rect = centered_rect(area, width, (lines.len() + 2) as u16);
    frame.render_widget(Clear, rect);
    frame.render_widget(Paragraph::new(lines).block(modal_block(" Delete ")), rect);
}

fn render_transfer(frame: &mut Frame, label: &str, job: Option<&TransferJob>, area: Rect) {
    let rect = centered_rect(area, 64, 7);
    frame.render_widget(Clear, rect);
    let mut lines = vec![
        Line::from(""),
        Line::from(vec![
            Span::raw("  "),
            Span::styled(
                truncate(label, rect.width.saturating_sub(6) as usize),
                accent_style(),
            ),
        ]),
    ];
    if let Some(job) = job {
        lines.push(transfer_progress_line(
            job,
            rect.width.saturating_sub(6) as usize,
        ));
        if let Some(note) = &job.note {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(
                    truncate(note, rect.width.saturating_sub(6) as usize),
                    danger_style(),
                ),
            ]));
        }
    } else {
        lines.push(Line::from(vec![
            Span::raw("  "),
            Span::styled("starting...", dim_style()),
        ]));
    }
    lines.push(Line::from(""));

    frame.render_widget(Paragraph::new(lines).block(modal_block(" Transfer ")), rect);
}

fn transfer_progress_line(job: &TransferJob, width: usize) -> Line<'static> {
    Line::from(vec![
        Span::raw("  "),
        Span::styled(truncate(&transfer_progress_text(job), width), dim_style()),
    ])
}

fn transfer_progress_text(job: &TransferJob) -> String {
    let speed = format_transfer_speed(job.speed_bps);
    let transferred = browser::format_size(job.transferred_bytes);
    match job.total_bytes {
        Some(total) => {
            let percent = transfer_percent(job).unwrap_or(0);
            let bar = transfer_progress_bar(job, 12);
            format!(
                "{bar} {percent:>3}%  {transferred} / {}  {speed}",
                browser::format_size(total)
            )
        }
        None => format!("{transferred} transferred  {speed}"),
    }
}

fn transfer_progress_bar(job: &TransferJob, width: usize) -> String {
    let Some(total) = job.total_bytes else {
        return String::new();
    };
    if width == 0 {
        return String::new();
    }
    let filled = if total == 0 {
        width
    } else {
        let transferred = job.transferred_bytes.min(total);
        ((transferred as f64 / total as f64) * width as f64).round() as usize
    }
    .min(width);
    format!("[{}{}]", "█".repeat(filled), "░".repeat(width - filled))
}

fn transfer_percent(job: &TransferJob) -> Option<u64> {
    let total = job.total_bytes?;
    if total == 0 {
        return Some(100);
    }
    Some(((job.transferred_bytes.min(total) as u128 * 100) / total as u128) as u64)
}

fn format_transfer_speed(speed_bps: Option<u64>) -> String {
    speed_bps
        .map(|speed| format!("{}/s", browser::format_size(speed)))
        .unwrap_or_else(|| "--/s".to_string())
}

fn transfer_status(status: TransferJobStatus) -> (&'static str, Style) {
    match status {
        TransferJobStatus::Running => ("running", accent_style()),
        TransferJobStatus::Succeeded => ("done", success_style()),
        TransferJobStatus::Failed => ("failed", danger_style()),
    }
}

fn format_duration(seconds: i64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m{}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h{}m", seconds / 3600, (seconds % 3600) / 60)
    }
}

fn format_endpoint(host: &HostEntry) -> String {
    let user = host.user.as_deref().unwrap_or("");
    let hostname = host.hostname.as_deref().unwrap_or(&host.alias);
    let port = host.port.as_deref().unwrap_or("");
    let mut endpoint = String::new();
    if !user.is_empty() {
        endpoint.push_str(user);
        endpoint.push('@');
    }
    endpoint.push_str(hostname);
    if !port.is_empty() {
        endpoint.push(':');
        endpoint.push_str(port);
    }
    if let Some(identity) = host.identity_file.as_deref() {
        endpoint.push_str("  ");
        endpoint.push_str(identity);
    }
    endpoint
}

fn detail_line(label: &'static str, value: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(format!("{label:<9}"), label_style()),
        Span::raw(value.to_string()),
    ])
}

fn availability_marker(status: HostAvailability) -> (&'static str, Style) {
    match status {
        HostAvailability::Unknown => ("○", dim_style()),
        HostAvailability::Checking => ("…", warning_style()),
        HostAvailability::Reachable { .. } => ("●", success_style()),
        HostAvailability::Slow { .. } => ("▲", warning_style()),
        HostAvailability::Unreachable => ("x", danger_style()),
    }
}

fn availability_label(status: HostAvailability) -> String {
    match status {
        HostAvailability::Unknown => "unknown".to_string(),
        HostAvailability::Checking => "checking".to_string(),
        HostAvailability::Reachable { rtt_ms } => format!("reachable ({})", format_rtt(rtt_ms)),
        HostAvailability::Slow { rtt_ms } => format!("slow ({})", format_rtt(rtt_ms)),
        HostAvailability::Unreachable => "unreachable".to_string(),
    }
}

fn availability_text_style(status: HostAvailability) -> Style {
    match status {
        HostAvailability::Unknown => dim_style(),
        HostAvailability::Checking => warning_style(),
        HostAvailability::Reachable { .. } => success_style(),
        HostAvailability::Slow { .. } => warning_style(),
        HostAvailability::Unreachable => danger_style(),
    }
}

fn format_rtt(ms: u32) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 9950 {
        format!("{:.1}s", ms as f32 / 1000.0)
    } else {
        "10s+".to_string()
    }
}

const ACTIVITY_BLOCKS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
const ACTIVITY_RANGES: &[(i64, &str, &str)] = &[
    (5, "5d", "~2d"),
    (10, "10d", "~5d"),
    (14, "2w", "~1w"),
    (30, "30d", "~2w"),
    (60, "2mo", "~1mo"),
    (180, "6mo", "~3mo"),
    (365, "1y", "~6mo"),
];

fn login_activity_chart(timestamps: &[i64], chart_width: usize, now: i64) -> Vec<Line<'static>> {
    if timestamps.is_empty() || chart_width == 0 {
        return Vec::new();
    }

    let oldest = timestamps
        .iter()
        .copied()
        .filter(|&ts| ts <= now)
        .min()
        .unwrap_or(now);
    let data_age_days = now.saturating_sub(oldest) / 86_400 + 1;
    let chart_days = ACTIVITY_RANGES
        .iter()
        .find(|(days, _, _)| *days >= data_age_days)
        .map(|(days, _, _)| *days)
        .or_else(|| ACTIVITY_RANGES.last().map(|range| range.0))
        .unwrap_or(365);
    let range_secs = chart_days * 86_400;
    let cutoff = now.saturating_sub(range_secs);
    let bucket_secs = range_secs as f64 / chart_width as f64;
    let mut buckets = vec![0u64; chart_width];

    for &ts in timestamps {
        if ts < cutoff || ts > now {
            continue;
        }
        let age = now.saturating_sub(ts);
        let idx =
            chart_width - 1 - ((age as f64 / bucket_secs).floor() as usize).min(chart_width - 1);
        buckets[idx] = buckets[idx].saturating_add(1);
    }

    if buckets.iter().all(|&bucket| bucket == 0) {
        return Vec::new();
    }

    let max_value = buckets.iter().copied().max().unwrap_or(1).max(1);
    let heights = buckets
        .iter()
        .map(|&bucket| {
            if bucket == 0 {
                0
            } else {
                ((bucket as f64 / max_value as f64) * 8.0).ceil() as usize
            }
        })
        .collect::<Vec<_>>();

    let mut spans = Vec::new();
    let mut empty_run = String::new();
    let mut filled_run = String::new();
    for height in heights {
        if height == 0 {
            if !filled_run.is_empty() {
                spans.push(Span::styled(
                    std::mem::take(&mut filled_run),
                    accent_strong_style(),
                ));
            }
            empty_run.push('·');
        } else {
            if !empty_run.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut empty_run), dim_style()));
            }
            filled_run.push(ACTIVITY_BLOCKS[height.min(8)]);
        }
    }
    if !filled_run.is_empty() {
        spans.push(Span::styled(filled_run, accent_strong_style()));
    }
    if !empty_run.is_empty() {
        spans.push(Span::styled(empty_run, dim_style()));
    }

    vec![Line::from(spans), activity_axis(chart_width, chart_days)]
}

fn activity_axis(chart_width: usize, chart_days: i64) -> Line<'static> {
    let (left, middle) = ACTIVITY_RANGES
        .iter()
        .find(|(days, _, _)| *days == chart_days)
        .map(|(_, left, middle)| ((*left).to_string(), (*middle).to_string()))
        .unwrap_or_else(|| (format!("{chart_days}d"), String::new()));
    let right = "now";
    let label_width = left.len() + middle.len() + right.len();
    if !middle.is_empty() && chart_width > label_width + 4 {
        let total_gap = chart_width.saturating_sub(label_width);
        let left_gap = total_gap / 2;
        let right_gap = total_gap - left_gap;
        Line::from(vec![
            Span::styled(left, dim_style()),
            Span::raw(" ".repeat(left_gap)),
            Span::styled(middle, dim_style()),
            Span::raw(" ".repeat(right_gap)),
            Span::styled(right.to_string(), dim_style()),
        ])
    } else {
        let gap = chart_width.saturating_sub(left.len() + right.len());
        Line::from(vec![
            Span::styled(left, dim_style()),
            Span::raw(" ".repeat(gap)),
            Span::styled(right.to_string(), dim_style()),
        ])
    }
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Lays `items` out left to right, starting a new line whenever the next one
/// would run past `width`. An item wider than `width` gets a line to itself.
fn flow_lines(
    items: impl IntoIterator<Item = Vec<Span<'static>>>,
    separator: &'static str,
    width: usize,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut current: Vec<Span<'static>> = Vec::new();
    let mut current_width = 0;
    for item in items {
        let item_width: usize = item.iter().map(Span::width).sum();
        if !current.is_empty() {
            if current_width + separator.width() + item_width > width {
                lines.push(Line::from(std::mem::take(&mut current)));
                current_width = 0;
            } else {
                current.push(Span::raw(separator));
                current_width += separator.width();
            }
        }
        current.extend(item);
        current_width += item_width;
    }
    if !current.is_empty() {
        lines.push(Line::from(current));
    }
    lines
}

/// Key hints such as `Enter open  Esc cancel`, wrapped between hints to `width`.
fn hint_lines(hints: &[(&str, &str)], width: usize) -> Vec<Line<'static>> {
    flow_lines(
        hints.iter().map(|(key, label)| {
            vec![
                Span::styled(key.to_string(), accent_strong_style()),
                Span::raw(format!(" {label}")),
            ]
        }),
        "  ",
        width,
    )
}

/// Plain text wrapped between words to `width`.
fn wrap_text(text: &str, style: Style, width: usize) -> Vec<Line<'static>> {
    flow_lines(
        text.split_whitespace()
            .map(|word| vec![Span::styled(word.to_string(), style)]),
        " ",
        width,
    )
}

/// The names a confirm dialog lists, at most six, each cut to `width`.
fn name_list_lines(names: &[String], width: usize) -> Vec<Line<'static>> {
    let name_width = width.saturating_sub(2);
    let mut lines = names
        .iter()
        .take(6)
        .map(|name| Line::from(format!("  {}", truncate(name, name_width))))
        .collect::<Vec<_>>();
    if names.len() > 6 {
        lines.push(Line::from(format!("  ... and {} more", names.len() - 6)));
    }
    lines
}

/// A pane title such as ` Local  /srv/data  12 items `. When it does not fit
/// in `max_width`, the start of the path gives way first, keeping the
/// directory name and the item count in view.
fn pane_title(
    label: &str,
    path_prefix: &str,
    path: &str,
    filter: &str,
    count: usize,
    max_width: usize,
) -> String {
    let head = format!(" {label}  {path_prefix}");
    let tail = if filter.is_empty() {
        format!("  {count} items ")
    } else {
        format!("  filter:{filter}  {count} items ")
    };
    let room = max_width.saturating_sub(head.width() + tail.width());
    truncate(
        &format!("{head}{}{tail}", truncate_start(path, room)),
        max_width,
    )
}

/// The width a modal gets: `preferred`, or less on a narrow screen.
fn modal_width(area: Rect, preferred: u16) -> u16 {
    preferred.min(area.width.saturating_sub(4))
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width.saturating_sub(4));
    let height = height.min(area.height.saturating_sub(4));
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

fn panel_block(title: impl Into<String>, active: bool) -> Block<'static> {
    let border_style = if active { accent_style() } else { dim_style() };
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(title.into(), label_style()))
        .border_style(border_style)
}

fn modal_block(title: impl Into<String>) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(title.into(), label_style()))
        .border_style(accent_style())
}

fn brand_style() -> Style {
    Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD)
}

fn accent_style() -> Style {
    Style::default().fg(Color::Cyan)
}

fn accent_strong_style() -> Style {
    accent_style().add_modifier(Modifier::BOLD)
}

fn accent_warm_style() -> Style {
    Style::default().fg(Color::Yellow)
}

fn text_style() -> Style {
    Style::default()
}

fn text_strong_style() -> Style {
    text_style().add_modifier(Modifier::BOLD)
}

fn dim_style() -> Style {
    Style::default().fg(Color::DarkGray)
}

fn label_style() -> Style {
    dim_style().add_modifier(Modifier::BOLD)
}

fn message_style() -> Style {
    Style::default().fg(Color::Gray)
}

fn warning_style() -> Style {
    Style::default().fg(Color::LightYellow)
}

fn success_style() -> Style {
    Style::default().fg(Color::LightGreen)
}

fn danger_style() -> Style {
    Style::default().fg(Color::LightRed)
}

fn selection_style() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

fn key(value: &'static str) -> Span<'static> {
    Span::styled(value, accent_strong_style())
}

fn pad_right(value: &str, width: usize) -> String {
    let padding = width.saturating_sub(value.width());
    format!("{value}{}", " ".repeat(padding))
}

fn truncate(value: &str, max_width: usize) -> String {
    if value.width() <= max_width {
        return value.to_string();
    }
    if max_width <= 1 {
        return "...".to_string();
    }

    let target = max_width.saturating_sub(3);
    let mut out = String::new();
    let mut width = 0;
    for ch in value.chars() {
        let ch_width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + ch_width > target {
            break;
        }
        out.push(ch);
        width += ch_width;
    }
    out.push_str("...");
    out
}

fn truncate_start(value: &str, max_width: usize) -> String {
    if value.width() <= max_width {
        return value.to_string();
    }
    if max_width == 0 {
        return String::new();
    }
    if max_width <= 3 {
        return ".".repeat(max_width);
    }

    let target = max_width - 3;
    let mut chars = Vec::new();
    let mut width = 0;
    for ch in value.chars().rev() {
        let ch_width = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if width + ch_width > target {
            break;
        }
        chars.push(ch);
        width += ch_width;
    }
    chars.reverse();

    let tail = chars.into_iter().collect::<String>();
    format!("...{tail}")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::widgets::ListState;

    use super::*;
    use crate::app::PasswordPrompt;
    use crate::browser::SortMode;
    use crate::remote::Connection;

    fn test_app(dir: &Path) -> App {
        let config = dir.join("config");
        std::fs::write(
            &config,
            "Host alpha\n  HostName 10.0.0.1\n  User me\n\nHost beta\n  HostName beta.example.com\n",
        )
        .unwrap();
        App::new(config, None, dir.to_path_buf(), None, false).unwrap()
    }

    fn open_files(app: &mut App) {
        let entry = |name: &str, is_dir: bool| Entry {
            name: name.to_string(),
            is_dir,
            is_link: false,
            size: (!is_dir).then_some(2048),
            modified: None,
        };
        let mut local_state = ListState::default();
        local_state.select(Some(0));
        let mut remote_state = ListState::default();
        remote_state.select(Some(0));
        app.file = Some(FileSession {
            connection: Connection {
                host: "alpha".to_string(),
                config_path: None,
                password: None,
            },
            local_path: PathBuf::from("/Users/me/projects/sft"),
            remote_path: "/home/me/backups/2026/december/nightly".to_string(),
            remote_home: "/home/me".to_string(),
            local_entries: vec![entry("src", true), entry("Cargo.toml", false)],
            remote_entries: vec![entry("logs", true), entry("report.csv", false)],
            local_state,
            remote_state,
            local_selected: HashSet::new(),
            remote_selected: HashSet::new(),
            active: Pane::Local,
            show_hidden: false,
            sort: SortMode::Name,
            local_filter: String::new(),
            remote_filter: String::new(),
            local_error: None,
            remote_error: None,
            remote_loading: false,
            remote_restore_selection: None,
            confirm: None,
            delete_confirm: None,
            transferring: None,
        });
        app.screen = Screen::Files;
    }

    fn draw(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| render(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
            .collect()
    }

    /// The row and column where `needle` first shows up on screen.
    fn find(screen: &[String], needle: &str) -> Option<(usize, usize)> {
        screen.iter().enumerate().find_map(|(row, line)| {
            line.find(needle)
                .map(|byte| (row, line[..byte].chars().count()))
        })
    }

    fn text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn portrait_means_taller_than_wide_or_too_narrow_for_two_panes() {
        let size = |width, height| Rect::new(0, 0, width, height);
        assert!(!is_portrait(size(80, 24)), "classic terminal");
        assert!(!is_portrait(size(200, 50)), "wide desktop window");
        assert!(!is_portrait(size(100, 50)), "square on screen");
        assert!(is_portrait(size(45, 40)), "phone held upright");
        assert!(is_portrait(size(120, 70)), "rotated monitor");
        assert!(is_portrait(size(70, 24)), "narrow split");
        assert!(!is_portrait(size(60, 15)), "too short to stack");
    }

    #[test]
    fn hints_wrap_between_whole_hints() {
        let hints = [("Enter", "open"), ("Tab", "switch"), ("q", "quit")];
        assert_eq!(
            text(&hint_lines(&hints, 80)),
            ["Enter open  Tab switch  q quit"]
        );
        assert_eq!(
            text(&hint_lines(&hints, 22)),
            ["Enter open  Tab switch", "q quit"]
        );
        assert_eq!(
            text(&hint_lines(&hints, 4)),
            ["Enter open", "Tab switch", "q quit"]
        );
    }

    #[test]
    fn text_wraps_between_words() {
        assert_eq!(
            text(&wrap_text("Leave blank to use key/agent.", dim_style(), 18)),
            ["Leave blank to use", "key/agent."]
        );
    }

    #[test]
    fn pane_title_gives_up_the_start_of_the_path_first() {
        assert_eq!(
            pane_title("Local", "", "/srv/data", "", 3, 40),
            " Local  /srv/data  3 items "
        );
        assert_eq!(
            pane_title("Remote", "box:", "/home/me/projects/sft/target", "", 12, 36),
            " Remote  box:...ft/target  12 items "
        );
        assert_eq!(
            pane_title("Local", "", "/srv/data/archive", "log", 5, 40),
            " Local  ...archive  filter:log  5 items "
        );
    }

    #[test]
    fn portrait_stacks_file_panes_at_full_width() {
        let layout = files_layout(Rect::new(0, 0, 44, 40), 5, true);
        assert_eq!(layout.local.width, 44);
        assert_eq!(layout.remote.width, 44);
        assert_eq!(layout.remote.y, layout.local.bottom());

        let wide = files_layout(Rect::new(0, 0, 120, 30), 3, false);
        assert_eq!(wide.local.y, wide.remote.y);
        assert_eq!(wide.remote.x, wide.local.right());
    }

    #[test]
    fn portrait_file_screen_stacks_local_over_remote() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(dir.path());
        open_files(&mut app);
        let screen = draw(&mut app, 44, 40);

        let (local_row, local_col) = find(&screen, " Local ").expect("local title");
        let (remote_row, remote_col) = find(&screen, " Remote ").expect("remote title");
        assert!(remote_row > local_row, "{}", screen.join("\n"));
        assert_eq!((local_col, remote_col), (1, 1), "{}", screen.join("\n"));
        for needle in ["Cargo.toml", "report.csv", "nightly", "q back/quit"] {
            assert!(
                find(&screen, needle).is_some(),
                "{needle} missing:\n{}",
                screen.join("\n")
            );
        }
    }

    #[test]
    fn wide_file_screen_keeps_panes_side_by_side() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(dir.path());
        open_files(&mut app);
        let screen = draw(&mut app, 120, 30);

        let (local_row, _) = find(&screen, " Local ").expect("local title");
        let (remote_row, remote_col) = find(&screen, " Remote ").expect("remote title");
        assert_eq!(local_row, remote_row);
        assert_eq!(remote_col, 61);
        assert_eq!(
            screen[27].trim_end(),
            "Enter open/copy  Tab switch  Space/m select  a/^A all  . hidden  s sort  r refresh  cc copy path"
        );
    }

    #[test]
    fn portrait_host_screen_puts_details_below_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(dir.path());
        let screen = draw(&mut app, 44, 40);

        let (list_row, _) = find(&screen, "SSH Hosts").expect("host list");
        let (details_row, details_col) = find(&screen, " Host Details ").expect("details");
        assert!(details_row > list_row, "{}", screen.join("\n"));
        assert_eq!(details_col, 1);
        assert!(find(&screen, "q quit").is_some(), "{}", screen.join("\n"));
    }

    #[test]
    fn narrow_password_prompt_wraps_instead_of_cutting_text() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = test_app(dir.path());
        app.password_prompt = Some(PasswordPrompt {
            host: "alpha".to_string(),
            input: String::new(),
            return_to: Screen::Hosts,
            open_after_save: true,
        });
        app.screen = Screen::PasswordPrompt;
        let screen = draw(&mut app, 44, 30);

        for needle in ["use key/agent.", "empty Enter use key/agent"] {
            assert!(
                find(&screen, needle).is_some(),
                "{needle} missing:\n{}",
                screen.join("\n")
            );
        }
    }
}
