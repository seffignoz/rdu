use crate::{
    file_action::TrashTarget,
    model::{Browser, View, parse_size, safe_label, size},
    scan::{Id, Kind, Options, Snapshot},
};
use chrono::{DateTime, Local};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{
    DefaultTerminal, Frame,
    layout::{Constraint::*, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph, Row, Table, Tabs, Wrap},
};
use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

const ACCENT: Color = Color::Rgb(112, 218, 198);
const GOLD: Color = Color::Rgb(240, 189, 115);
const MUTED: Color = Color::Rgb(149, 165, 185);
const PANEL: Color = Color::Rgb(30, 43, 61);
const SELECT: Color = Color::Rgb(39, 69, 80);
const INK: Color = Color::Rgb(224, 233, 241);

pub fn date(time: Option<SystemTime>) -> String {
    time.map(|t| {
        DateTime::<Local>::from(t)
            .format("%Y-%m-%d %H:%M")
            .to_string()
    })
    .unwrap_or_else(|| "—".into())
}

enum Dialog {
    Help,
    Threshold { input: String, error: String },
    Details,
    Trash(TrashTarget),
    Notice(String),
}

fn popup(f: &mut Frame, title: &str, lines: Vec<Line>, height: u16) {
    let bounds = f.area();
    let width = bounds.width.saturating_sub(2).min(82);
    let height = height.min(bounds.height);
    let area = Rect::new(
        (bounds.width - width) / 2,
        (bounds.height - height) / 2,
        width,
        height,
    );
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .title(format!(" {title} "))
        .border_style(Style::default().fg(ACCENT));
    f.render_widget(
        Paragraph::new(lines)
            .style(Style::default().bg(PANEL).fg(INK))
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render(
    f: &mut Frame,
    app: &Browser,
    options: Options,
    offset: &mut usize,
    dialog: &Option<Dialog>,
    status: &str,
) {
    let area = f.area();
    if area.height < 10 || area.width < 40 {
        f.render_widget(
            Paragraph::new("rdu · Enlarge terminal to 40 × 10. q quits.").wrap(Wrap { trim: true }),
            area,
        );
        return;
    }
    let wide = area.width >= 76;
    let dates = area.width >= 64;
    let [head, tabs, context, body, detail, footer] = Layout::vertical([
        Length(1),
        Length(2),
        Length(1),
        Min(3),
        Length(2),
        Length(1),
    ])
    .areas(area);
    let root = safe_label(&app.scan.root.to_string_lossy());
    let metric = if options.apparent {
        "apparent"
    } else {
        "on disk"
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            " RDU ".black().bg(ACCENT).bold(),
            format!("   {} {metric}", size(app.scan.nodes[0].bytes))
                .fg(INK)
                .bold(),
            format!("   {} entries", app.scan.nodes.len() - 1 - app.scan.removed).fg(MUTED),
            if app.scan.errors > 0 {
                format!("   ⚠ {} read errors", app.scan.errors).fg(GOLD)
            } else {
                "".into()
            },
        ]))
        .bg(PANEL),
        head,
    );
    let labels: Vec<_> = View::ALL
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let text = if area.width >= 76 {
                v.label()
            } else {
                ["Tree", "Biggest", "New files", "New dirs"][i]
            };
            Line::from(if area.width >= 59 {
                format!("{} {text}", i + 1)
            } else {
                text.into()
            })
        })
        .collect();
    f.render_widget(
        Tabs::new(labels)
            .select(app.view as usize)
            .divider(" ")
            .padding("", " ")
            .style(Style::default().fg(MUTED))
            .highlight_style(Style::default().fg(ACCENT).bold())
            .block(
                Block::new()
                    .borders(Borders::BOTTOM)
                    .border_style(Style::default().fg(PANEL)),
            ),
        tabs,
    );
    let location = if app.view == View::Browse {
        safe_label(
            &app.scan
                .root
                .join(app.scan.relative(app.directory))
                .to_string_lossy(),
        )
    } else {
        root
    };
    let scope = if app.view.is_recent() {
        format!(" ≥ {}  ·  ", size(app.minimum))
    } else {
        " ".into()
    };
    f.render_widget(
        Paragraph::new(Line::from(vec![
            scope.fg(GOLD),
            format!("{} items  ·  ", app.rows.len()).fg(MUTED),
            location.fg(INK),
        ])),
        context,
    );
    let visible = usize::from(body.height.saturating_sub(1)).max(1);
    *offset = (*offset)
        .min(app.selected)
        .max((app.selected + 1).saturating_sub(visible))
        .min(app.rows.len().saturating_sub(visible));
    let denominator = if app.view == View::Browse {
        app.scan.nodes[app.directory].bytes
    } else {
        app.scan.nodes[0].bytes
    };
    let mut columns = vec![Min(10), Length(11)];
    let mut headers = vec![
        if app.view == View::Browse {
            "  NAME"
        } else {
            "  PATH"
        },
        "SIZE",
    ];
    if wide {
        columns.push(Length(16));
        headers.push("SHARE");
    }
    if dates {
        columns.push(Length(16));
        headers.push("CREATED");
    }
    let rows = app
        .rows
        .iter()
        .enumerate()
        .skip(*offset)
        .take(visible)
        .map(|(idx, &id)| {
            let n = &app.scan.nodes[id];
            let path = if app.view == View::Browse {
                n.name.to_string_lossy()
            } else {
                std::borrow::Cow::Owned(app.scan.relative(id).to_string_lossy().into_owned())
            };
            let (prefix, color) = match n.kind {
                Kind::Directory => ("▸ ", ACCENT),
                Kind::Link => ("↗ ", GOLD),
                Kind::File => ("  ", INK),
                Kind::Other => ("· ", MUTED),
            };
            let mark = if n.incomplete {
                "! "
            } else if n.duplicate {
                "≈ "
            } else {
                prefix
            };
            let mut cells = vec![
                Line::from(format!("{mark}{}", safe_label(&path))).fg(color),
                Line::from(size(n.bytes)).fg(INK),
            ];
            if wide {
                let ratio = if denominator == 0 {
                    0.
                } else {
                    n.bytes as f64 / denominator as f64
                };
                let filled = (ratio * 8.).round() as usize;
                cells.push(Line::from(vec![
                    "█".repeat(filled).fg(ACCENT),
                    "░".repeat(8 - filled).fg(MUTED),
                    format!(" {:>4.0}%", ratio * 100.).fg(MUTED),
                ]));
            }
            if dates {
                cells.push(Line::from(date(n.created)).fg(MUTED));
            }
            let row = Row::new(cells);
            if idx == app.selected {
                row.style(Style::default().bg(SELECT).add_modifier(Modifier::BOLD))
            } else {
                row
            }
        });
    f.render_widget(
        Table::new(rows, columns)
            .column_spacing(1)
            .header(Row::new(headers).style(Style::default().fg(MUTED).bg(PANEL).bold())),
        body,
    );
    if app.rows.is_empty() {
        let text = if app.view.is_recent() {
            "No entries with a known creation time meet the minimum. Press m to change it."
        } else {
            "No entries in this view."
        };
        f.render_widget(
            Paragraph::new(text).fg(MUTED).wrap(Wrap { trim: true }),
            Rect::new(
                body.x,
                body.y + 1,
                body.width,
                body.height.saturating_sub(1),
            ),
        );
    }
    let summary = app
        .rows
        .get(app.selected)
        .map(|&id| {
            let n = &app.scan.nodes[id];
            let note = if n.incomplete {
                " · partial"
            } else if n.duplicate {
                " · already counted"
            } else {
                ""
            };
            format!(
                " {}/{}  ·  {}{}  ·  {}",
                app.selected + 1,
                app.rows.len(),
                size(n.bytes),
                note,
                safe_label(&app.scan.relative(id).to_string_lossy())
            )
        })
        .unwrap_or_default();
    f.render_widget(
        Paragraph::new(if status.is_empty() {
            summary
        } else {
            format!(" {status}")
        })
        .fg(INK)
        .block(
            Block::new()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(PANEL)),
        ),
        detail,
    );
    let keys = if wide {
        " ↑↓ Move   ↵ Open   ← Parent   1–4 Views   D Trash   m Minimum   ? Help"
    } else {
        " ↑↓ Move   ↵ Open   D Trash   ? Help"
    };
    f.render_widget(Paragraph::new(keys).fg(MUTED).bg(PANEL), footer);

    match dialog {
        Some(Dialog::Trash(target)) => popup(
            f,
            "Move file to Trash?",
            vec![
                "y moves this file to Trash. Enter, n or Esc cancels."
                    .fg(GOLD)
                    .into(),
                safe_label(&target.path.to_string_lossy()).into(),
            ],
            area.height.min(12),
        ),
        Some(Dialog::Notice(message)) => popup(
            f,
            "File action",
            vec![
                message.as_str().fg(GOLD).into(),
                "Press any key to close".into(),
            ],
            8,
        ),
        Some(Dialog::Help) => popup(
            f,
            "Keyboard",
            vec![
                "1–4 / Tab      Switch view".into(),
                "↑ ↓ / k j      Select an entry".into(),
                "PgUp / PgDn    Move one page".into(),
                "Home / End     First / last entry".into(),
                "→ / Enter / l  Open directory or locate ranked file".into(),
                "← / h          Parent or return to browser".into(),
                "D              Move selected file to Trash (asks first)".into(),
                "m              Set minimum size for newest views".into(),
                "i              Inspect path and scan details".into(),
                "r              Rescan from the root".into(),
                "q / Ctrl-C     Quit".into(),
                "Esc            Close dialog".into(),
            ],
            15,
        ),
        Some(Dialog::Threshold { input, error }) => popup(
            f,
            "Minimum size",
            vec![
                "Minimum for newest files and folders (e.g. 50MiB).".into(),
                format!("› {input}▏").fg(ACCENT).into(),
                error.clone().fg(GOLD).into(),
                "Enter applies   Esc cancels".fg(MUTED).into(),
            ],
            7,
        ),
        Some(Dialog::Details) => {
            let id = app.rows.get(app.selected).copied().unwrap_or(app.directory);
            let n = &app.scan.nodes[id];
            let mut lines = vec![
                safe_label(&app.scan.root.join(app.scan.relative(id)).to_string_lossy())
                    .fg(ACCENT)
                    .into(),
                format!("{} bytes {metric}", n.bytes).into(),
                format!("Created   {}", date(n.created)).into(),
                format!(
                    "Scan   {} read errors · {} mount entries skipped",
                    app.scan.errors, app.scan.skipped_mounts
                )
                .into(),
            ];
            if let Some(err) = &app.scan.first_error {
                lines.push(safe_label(err).fg(GOLD).into());
            }
            if n.incomplete {
                lines.push(
                    "Some entries in this subtree could not be read."
                        .fg(GOLD)
                        .into(),
                );
            }
            if n.duplicate {
                lines.push(
                    "This inode was already counted at another path."
                        .fg(GOLD)
                        .into(),
                );
            }
            lines.push("Esc closes".fg(MUTED).into());
            popup(f, "Details", lines, area.height.min(18));
        }
        None => {}
    }
}

fn quit_key(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

fn key_event(event: Event) -> Option<KeyEvent> {
    if let Event::Key(key) = event
        && key.kind != KeyEventKind::Release
    {
        Some(key)
    } else {
        None
    }
}

fn load(term: &mut DefaultTerminal, root: &Path, options: Options) -> io::Result<Option<Snapshot>> {
    let count = Arc::new(AtomicUsize::new(0));
    let progress = Arc::clone(&count);
    let (tx, rx) = mpsc::sync_channel(1);
    let path = root.to_owned();
    thread::spawn(move || {
        let _ = tx.send(Snapshot::read(path, options, &progress));
    });
    let start = Instant::now();
    loop {
        match rx.recv_timeout(Duration::from_millis(16)) {
            Ok(scan) => return scan.map(Some),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("scan worker stopped"));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        term.draw(|f| {
            popup(
                f,
                "RDU / Scanning",
                vec![
                    safe_label(&root.to_string_lossy()).fg(ACCENT).into(),
                    format!(
                        "{} entries seen   ·   {:.1}s",
                        count.load(Ordering::Relaxed),
                        start.elapsed().as_secs_f32()
                    )
                    .into(),
                    "q quits".fg(MUTED).into(),
                ],
                6,
            )
        })?;
        if event::poll(Duration::ZERO)?
            && let Some(key) = key_event(event::read()?)
            && (quit_key(key) || key.code == KeyCode::Char('q'))
        {
            return Ok(None);
        }
    }
}

enum Update {
    Moved(Id),
    Failed(io::Error),
    Scanned(io::Result<Snapshot>),
}

fn refresh(root: PathBuf, options: Options, target: Option<TrashTarget>) -> mpsc::Receiver<Update> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        if let Some(target) = target {
            if let Err(error) = target.move_to_trash() {
                let _ = tx.send(Update::Failed(error));
                return;
            }
            if tx.send(Update::Moved(target.id)).is_err() {
                return;
            }
        }
        let _ = tx.send(Update::Scanned(Snapshot::read(
            root,
            options,
            &AtomicUsize::new(0),
        )));
    });
    rx
}

fn interactive(
    term: &mut DefaultTerminal,
    root: PathBuf,
    options: Options,
    minimum: u64,
    view: View,
) -> io::Result<()> {
    let Some(scan) = load(term, &root, options)? else {
        return Ok(());
    };
    let mut app = Browser::new(scan, minimum, view);
    let mut offset = 0;
    let mut dialog = None;
    let mut pending: Option<mpsc::Receiver<Update>> = None;
    let mut status = String::new();
    let mut waiting_for_move = false;
    loop {
        if let Some(rx) = &pending {
            match rx.try_recv() {
                Ok(Update::Moved(id)) => {
                    waiting_for_move = false;
                    app.detach_file(id);
                    status = "Moved to Trash · refreshing disk usage…".into();
                }
                Ok(Update::Scanned(result)) => {
                    match result {
                        Ok(scan) => {
                            app = app.refreshed(scan);
                            status.clear();
                        }
                        Err(e) => {
                            status = format!("Refresh failed · {}", safe_label(&e.to_string()));
                        }
                    }
                    pending = None;
                }
                Ok(Update::Failed(error)) => {
                    waiting_for_move = false;
                    dialog = Some(Dialog::Notice(format!(
                        "Trash failed: {}",
                        safe_label(&error.to_string())
                    )));
                    pending = None;
                    status.clear();
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    waiting_for_move = false;
                    pending = None;
                    status = "Worker stopped. Press r to refresh.".into();
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        term.draw(|f| render(f, &app, options, &mut offset, &dialog, &status))?;
        if pending.is_some() && !event::poll(Duration::from_millis(40))? {
            continue;
        }
        let Some(key) = key_event(event::read()?) else {
            continue;
        };
        if quit_key(key) {
            break;
        }
        let bounds = term.size()?;
        if bounds.width < 40 || bounds.height < 10 {
            if key.code == KeyCode::Char('q') {
                break;
            }
            continue;
        }
        if let Some(active) = &mut dialog {
            match active {
                Dialog::Trash(target) => {
                    if key.code == KeyCode::Char('y') && key.modifiers.is_empty() {
                        pending = Some(refresh(root.clone(), options, Some(target.clone())));
                        waiting_for_move = true;
                        status = "Moving file to Trash…".into();
                    }
                    dialog = None;
                }
                Dialog::Threshold { input, error } => match key.code {
                    KeyCode::Esc => dialog = None,
                    KeyCode::Enter => match parse_size(input) {
                        Ok(n) => {
                            app.set_minimum(n);
                            dialog = None;
                        }
                        Err(e) => *error = e,
                    },
                    KeyCode::Backspace => {
                        input.pop();
                        error.clear();
                    }
                    KeyCode::Char(c) if input.len() < 32 && c.is_ascii_alphanumeric() => {
                        input.push(c);
                        error.clear();
                    }
                    _ => {}
                },
                _ => dialog = None,
            }
            continue;
        }
        let page = isize::try_from(bounds.height.saturating_sub(8))
            .unwrap_or(1)
            .max(1);
        match key.code {
            KeyCode::Char('q') => break,
            KeyCode::Char(c @ '1'..='4') => app.switch(View::ALL[(c as u8 - b'1') as usize]),
            KeyCode::Tab => app.cycle(1),
            KeyCode::BackTab => app.cycle(-1),
            KeyCode::Down | KeyCode::Char('j') => app.move_by(1),
            KeyCode::Up | KeyCode::Char('k') => app.move_by(-1),
            KeyCode::PageDown => app.move_by(page),
            KeyCode::PageUp => app.move_by(-page),
            KeyCode::Home | KeyCode::Char('g') => app.selected = 0,
            KeyCode::End | KeyCode::Char('G') => app.move_by(isize::MAX),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => app.open(),
            KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => app.up(),
            KeyCode::Char('m') => {
                dialog = Some(Dialog::Threshold {
                    input: String::new(),
                    error: String::new(),
                })
            }
            KeyCode::Char('?') | KeyCode::F(1) => dialog = Some(Dialog::Help),
            KeyCode::Char('i') => dialog = Some(Dialog::Details),
            KeyCode::Char('D') if pending.is_none() => {
                dialog = app.rows.get(app.selected).map(|&id| {
                    TrashTarget::selected(&app.scan, id)
                        .map(Dialog::Trash)
                        .unwrap_or_else(|| {
                            Dialog::Notice("Select a regular file to move to Trash.".into())
                        })
                });
            }
            KeyCode::Char('r') if pending.is_none() => {
                pending = Some(refresh(root.clone(), options, None));
                status = "Refreshing disk usage…".into();
            }
            _ => {}
        }
    }
    // Honor an already-confirmed move even if q follows y immediately.
    if waiting_for_move && let Some(rx) = pending {
        match rx.recv().map_err(io::Error::other)? {
            Update::Moved(_) => {}
            Update::Failed(error) => return Err(error),
            Update::Scanned(_) => return Err(io::Error::other("missing Trash result")),
        }
    }
    Ok(())
}

pub fn run(root: PathBuf, options: Options, minimum: u64, view: View) -> io::Result<()> {
    let mut term = ratatui::init();
    let result = interactive(&mut term, root, options, minimum, view);
    ratatui::restore();
    result
}
