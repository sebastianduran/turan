//! Dibujado con ratatui: barra de pestañas, paneles, barra lateral de agentes y overlays.

use crate::app::{App, Mode, USAGE_PERIODS};
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap,
};
use ratatui::Frame;
use std::time::Duration;
use turan_core::usage::{fmt_cost, fmt_tokens, Totals};
use turan_core::AgentStatus;

pub const ACCENT: Color = Color::Rgb(124, 92, 255);
const WORKING: Color = Color::Rgb(245, 197, 66);
const WAITING: Color = Color::Rgb(255, 107, 154);
const OK: Color = Color::Rgb(61, 220, 151);
const DIM: Color = Color::Rgb(110, 116, 130);
const BAR_BG: Color = Color::Rgb(28, 28, 36);

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn status_color(s: AgentStatus) -> Color {
    match s {
        AgentStatus::Working => WORKING,
        AgentStatus::Waiting => WAITING,
        AgentStatus::Idle => OK,
        AgentStatus::Exited => DIM,
    }
}

fn status_icon(app: &App, s: AgentStatus) -> &'static str {
    match s {
        AgentStatus::Working => {
            SPINNER[(app.started.elapsed().as_millis() / 90) as usize % SPINNER.len()]
        }
        AgentStatus::Waiting => "◆",
        AgentStatus::Idle => "●",
        AgentStatus::Exited => "○",
    }
}

fn fmt_dur(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s => format!("{}h{:02}m", s / 3600, (s % 3600) / 60),
    }
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let [top, body, bottom] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(f.area());

    let (main, side) = if app.sidebar && body.width > app.cfg.sidebar_width + 30 {
        let [m, s] = Layout::horizontal([
            Constraint::Min(20),
            Constraint::Length(app.cfg.sidebar_width),
        ])
        .areas(body);
        (m, Some(s))
    } else {
        (body, None)
    };
    app.body = main;

    draw_tabs(f, app, top);
    draw_panes(f, app, main);
    if let Some(s) = side {
        draw_sidebar(f, app, s);
    }
    draw_status(f, app, bottom);

    match &app.mode {
        Mode::Picker(_) => draw_picker(f, app),
        Mode::Input(_) => draw_input(f, app),
        Mode::Help => draw_help(f, app),
        Mode::Usage => draw_usage(f, app),
        _ => {}
    }
}

fn draw_tabs(f: &mut Frame, app: &App, area: Rect) {
    let mut spans = vec![
        Span::styled(
            " turan ",
            Style::new()
                .bg(ACCENT)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(" {} ", app.workspace.name),
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            if app.ws_saved { "" } else { "(sin guardar) " },
            Style::new().fg(DIM),
        ),
    ];
    for (i, t) in app.tabs.iter().enumerate() {
        let working = app
            .agents
            .iter()
            .any(|a| a.tab == Some(i) && a.status == AgentStatus::Working);
        let waiting = app
            .agents
            .iter()
            .any(|a| a.tab == Some(i) && a.status == AgentStatus::Waiting);
        let mark = if waiting {
            Span::styled("◆", Style::new().fg(WAITING))
        } else if working {
            Span::styled(
                status_icon(app, AgentStatus::Working),
                Style::new().fg(WORKING),
            )
        } else if t.attention {
            Span::styled("●", Style::new().fg(OK))
        } else {
            Span::raw("")
        };
        let style = if i == app.active {
            Style::new()
                .bg(Color::Rgb(60, 50, 110))
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Gray)
        };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(format!(" {}:{} ", i + 1, t.name), style));
        spans.push(mark);
    }
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::new().bg(BAR_BG)),
        area,
    );
}

fn draw_panes(f: &mut Frame, app: &mut App, area: Rect) {
    let normal = matches!(app.mode, Mode::Normal);
    let Some(tab) = app.tabs.get_mut(app.active) else {
        return;
    };
    let n = tab.panes.len().max(1) as u32;
    let rects = Layout::horizontal((0..n).map(|_| Constraint::Ratio(1, n)))
        .spacing(1)
        .split(area);
    let focus = tab.focus;
    for (i, (pane, rect)) in tab.panes.iter_mut().zip(rects.iter()).enumerate() {
        let rect = *rect;
        pane.resize(rect.height, rect.width);
        let focused = i == focus;
        let cursor = render_screen(pane, rect, f.buffer_mut());
        if focused && normal {
            if let Some(pos) = cursor {
                f.set_cursor_position(pos);
            }
        }
        if i > 0 {
            let x = rect.x - 1;
            let color = if focused || i == focus + 1 {
                ACCENT
            } else {
                DIM
            };
            for y in rect.y..rect.y + rect.height {
                if let Some(c) = f.buffer_mut().cell_mut((x, y)) {
                    c.set_symbol("│").set_style(Style::new().fg(color));
                }
            }
        }
        if pane.scroll > 0 {
            let tag = format!(" historial −{} ", pane.scroll);
            let w = tag.chars().count() as u16;
            if rect.width > w {
                let r = Rect::new(rect.x + rect.width - w, rect.y, w, 1);
                f.render_widget(
                    Paragraph::new(tag).style(Style::new().bg(WORKING).fg(Color::Black)),
                    r,
                );
            }
        }
    }
}

fn conv(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

/// Copia la pantalla vt100 al buffer. Devuelve la posición del cursor si es visible.
fn render_screen(pane: &crate::pane::Pane, area: Rect, buf: &mut Buffer) -> Option<Position> {
    let parser = pane.parser.lock().unwrap();
    let screen = parser.screen();
    for row in 0..area.height {
        for col in 0..area.width {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            if cell.is_wide_continuation() {
                continue;
            }
            let mut style = Style::new()
                .fg(conv(cell.fgcolor()))
                .bg(conv(cell.bgcolor()));
            if cell.bold() {
                style = style.add_modifier(Modifier::BOLD);
            }
            if cell.italic() {
                style = style.add_modifier(Modifier::ITALIC);
            }
            if cell.underline() {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            if cell.inverse() {
                style = style.add_modifier(Modifier::REVERSED);
            }
            if let Some(out) = buf.cell_mut((area.x + col, area.y + row)) {
                let text = cell.contents();
                out.set_symbol(if text.is_empty() { " " } else { &text })
                    .set_style(style);
            }
        }
    }
    if screen.hide_cursor() || pane.scroll > 0 {
        return None;
    }
    let (r, c) = screen.cursor_position();
    (r < area.height && c < area.width).then(|| Position::new(area.x + c, area.y + r))
}

fn draw_sidebar(f: &mut Frame, app: &App, area: Rect) {
    let focused = matches!(app.mode, Mode::Sidebar);
    let working = app
        .agents
        .iter()
        .filter(|a| a.status == AgentStatus::Working)
        .count();
    let title = format!(" Agentes {} · {} activos ", app.agents.len(), working);
    let block = Block::new()
        .borders(Borders::LEFT)
        .border_type(BorderType::Thick)
        .border_style(Style::new().fg(if focused {
            ACCENT
        } else {
            Color::Rgb(50, 50, 64)
        }))
        .title(Span::styled(
            title,
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    f.render_widget(block, area);

    let installed: Vec<&str> = app
        .harnesses
        .iter()
        .zip(&app.installed)
        .filter(|(_, ok)| **ok)
        .map(|(h, _)| h.id.as_str())
        .collect();
    let footer_h = 3u16.min(inner.height);
    let [list_area, footer] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(footer_h)]).areas(inner);

    if app.agents.is_empty() {
        let msg = Paragraph::new(vec![
            Line::raw(""),
            Line::styled(" Sin agentes en ejecución.", Style::new().fg(DIM)),
            Line::styled(" Prefijo + a para lanzar uno.", Style::new().fg(DIM)),
        ]);
        f.render_widget(msg, list_area);
    } else {
        let width = list_area.width as usize;
        let items: Vec<ListItem> = app
            .agents
            .iter()
            .map(|a| {
                let color = status_color(a.status);
                let label = a.status.label();
                let name_w = width.saturating_sub(label.len() + 4);
                let mut name = a.harness_name.clone();
                if name.chars().count() > name_w {
                    name = name
                        .chars()
                        .take(name_w.saturating_sub(1))
                        .collect::<String>()
                        + "…";
                }
                let pad = width.saturating_sub(name.chars().count() + label.len() + 3);
                let l1 = Line::from(vec![
                    Span::styled(
                        format!(" {} ", status_icon(app, a.status)),
                        Style::new().fg(color),
                    ),
                    Span::styled(name, Style::new().add_modifier(Modifier::BOLD)),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(label, Style::new().fg(color)),
                ]);
                let place = match (&a.tab_name, a.tab) {
                    (Some(n), Some(t)) => format!("#{} {}", t + 1, n),
                    _ => a
                        .cwd
                        .as_deref()
                        .and_then(|c| c.rsplit(['/', '\\']).find(|s| !s.is_empty()))
                        .map(|d| format!("externo · {d}"))
                        .unwrap_or_else(|| "externo".into()),
                };
                let l2 = Line::styled(
                    format!(
                        "   {place} · {} · {:.0}% · {}MB",
                        fmt_dur(a.uptime_secs),
                        a.cpu,
                        a.memory_mb
                    ),
                    Style::new().fg(DIM),
                );
                ListItem::new(vec![l1, l2])
            })
            .collect();
        let mut state = ListState::default();
        if focused {
            state.select(Some(app.agent_sel));
        }
        let list = List::new(items).highlight_style(Style::new().bg(Color::Rgb(45, 40, 80)));
        f.render_stateful_widget(list, list_area, &mut state);
    }

    let foot = Paragraph::new(vec![
        Line::styled(" Instalados:", Style::new().fg(DIM)),
        Line::styled(
            format!(
                " {}",
                if installed.is_empty() {
                    "—".into()
                } else {
                    installed.join(" ")
                }
            ),
            Style::new().fg(OK),
        ),
    ])
    .wrap(Wrap { trim: true });
    f.render_widget(foot, footer);
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    let prefix = format!("Ctrl+{}", app.cfg.prefix.to_ascii_uppercase());
    let mode = match app.mode {
        Mode::Prefix => Span::styled(
            " PREFIJO ",
            Style::new()
                .bg(WORKING)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        ),
        Mode::Usage => Span::styled(
            " USO ",
            Style::new()
                .bg(ACCENT)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Mode::Sidebar => Span::styled(
            " AGENTES ",
            Style::new()
                .bg(ACCENT)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        _ => Span::styled(format!(" {prefix} ? ayuda "), Style::new().fg(DIM)),
    };
    let msg = app
        .status
        .as_ref()
        .filter(|(_, t)| t.elapsed() < Duration::from_secs(5))
        .map(|(m, _)| m.clone())
        .unwrap_or_default();
    let count = |s| app.agents.iter().filter(|a| a.status == s).count();
    let mail = match &app.team {
        Some(t) if t.unread > 0 => format!("✉ {}  ", t.unread),
        _ => String::new(),
    };
    let right = format!(
        "{mail}{} trabajando  {} esperan  {} inactivos ",
        count(AgentStatus::Working),
        count(AgentStatus::Waiting),
        count(AgentStatus::Idle)
    );
    let [l, m, r] = Layout::horizontal([
        Constraint::Length(mode.width() as u16),
        Constraint::Min(1),
        Constraint::Length(right.chars().count() as u16),
    ])
    .areas(area);
    f.render_widget(
        Paragraph::new(Line::default()).style(Style::new().bg(BAR_BG)),
        area,
    );
    f.render_widget(Paragraph::new(Line::from(mode)), l);
    f.render_widget(
        Paragraph::new(format!(" {msg}")).style(Style::new().fg(Color::White)),
        m,
    );
    f.render_widget(Paragraph::new(right).style(Style::new().fg(DIM)), r);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 3,
        w,
        h,
    )
}

fn overlay_block(title: &str) -> Block<'_> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Span::styled(
            title,
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ))
        .style(Style::new().bg(Color::Rgb(20, 20, 28)))
}

fn draw_picker(f: &mut Frame, app: &App) {
    let Mode::Picker(p) = &app.mode else { return };
    let vis = p.visible();
    let width = if p.wide { 120 } else { 64 };
    let area = centered(f.area(), width, vis.len() as u16 + 5);
    f.render_widget(Clear, area);
    let block = overlay_block(&p.title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [q, list_area] = Layout::vertical([Constraint::Length(2), Constraint::Min(1)]).areas(inner);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" › ", Style::new().fg(ACCENT)),
            Span::raw(p.filter.clone()),
            Span::styled("▏", Style::new().fg(ACCENT)),
        ])),
        q,
    );
    let items: Vec<ListItem> = vis
        .iter()
        .map(|&i| {
            let it = &p.items[i];
            let s = if it.enabled {
                Style::new()
            } else {
                Style::new().fg(DIM)
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!(" {}", it.label), s.add_modifier(Modifier::BOLD)),
                Span::styled(format!("  {}", it.detail), Style::new().fg(DIM)),
            ]))
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(p.sel));
    let list = List::new(items).highlight_style(Style::new().bg(Color::Rgb(60, 50, 110)));
    f.render_stateful_widget(list, list_area, &mut state);
}

fn draw_input(f: &mut Frame, app: &App) {
    let Mode::Input(i) = &app.mode else { return };
    let area = centered(f.area(), 60, 4);
    f.render_widget(Clear, area);
    let title = format!(" {} ", i.prompt);
    let block = overlay_block(&title);
    let inner = block.inner(area);
    f.render_widget(block, area);
    f.render_widget(Paragraph::new(format!(" {}", i.buf)), inner);
    let x = inner.x + 1 + i.buf.chars().count() as u16;
    f.set_cursor_position(Position::new(
        x.min(inner.right().saturating_sub(1)),
        inner.y,
    ));
}

fn draw_help(f: &mut Frame, app: &App) {
    let p = format!("Ctrl+{}", app.cfg.prefix.to_ascii_uppercase());
    let rows = [
        ("c", "nueva pestaña"),
        ("a", "lanzar agente (claude, codex, opencode…)"),
        ("1-9 · n · p", "ir a pestaña / siguiente / anterior"),
        ("v · o · x", "dividir · cambiar panel · cerrar panel"),
        ("g / Tab", "agentes: ↑↓ y Enter salta o retoma"),
        ("s", "sesiones: historial de los agentes, Enter retoma"),
        ("e", "equipo: roles, tareas y mensajes para ti"),
        ("b", "mostrar/ocultar la barra de agentes"),
        ("w · W · S", "cambiar · crear · guardar workspace"),
        ("r", "renombrar pestaña"),
        ("u", "uso de modelos (tokens, costes, límites)"),
        (":", "paleta de comandos"),
        ("[", "historial (o Shift+RePág / AvPág)"),
        ("prefijo dos veces", "envía el prefijo al programa"),
        ("q", "salir"),
    ];
    let mut lines = vec![
        Line::styled(format!(" Prefijo: {p}, luego:"), Style::new().fg(DIM)),
        Line::raw(""),
    ];
    for (k, d) in rows {
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {k:<18}"),
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(d),
        ]));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled(
        " Cualquier tecla para cerrar",
        Style::new().fg(DIM),
    ));
    let area = centered(f.area(), 66, lines.len() as u16 + 2);
    f.render_widget(Clear, area);
    f.render_widget(Paragraph::new(lines).block(overlay_block(" Ayuda ")), area);
}

/// Celdas de una barra horizontal proporcional (`█` con fracción final).
fn bar(value: u64, max: u64, width: usize) -> String {
    if value == 0 || max == 0 || width == 0 {
        return String::new();
    }
    const PARTS: [&str; 8] = ["▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
    let eighths = ((value as f64 / max as f64) * (width * 8) as f64)
        .round()
        .max(1.0) as usize;
    let mut s = "█".repeat(eighths / 8);
    if !eighths.is_multiple_of(8) {
        s.push_str(PARTS[eighths % 8 - 1]);
    }
    s
}

fn trunc(s: &str, w: usize) -> String {
    if s.chars().count() <= w {
        format!("{s:<w$}")
    } else {
        s.chars().take(w.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn totals_line(t: &Totals) -> String {
    format!(
        "{:>9} {:>9} {:>9} {:>9} {:>9} {:>9}",
        fmt_tokens(t.tokens.input),
        fmt_tokens(t.tokens.output),
        fmt_tokens(t.tokens.cache_read),
        fmt_tokens(t.tokens.cache_write),
        fmt_tokens(t.tokens.total()),
        fmt_cost(t)
    )
}

fn draw_usage(f: &mut Frame, app: &App) {
    let area = centered(
        f.area(),
        f.area().width.saturating_sub(4).min(120),
        f.area().height.saturating_sub(2),
    );
    f.render_widget(Clear, area);
    let block = overlay_block(" Uso de modelos ");
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    let u = &app.usage;
    let mut tabs = vec![Span::raw(" ")];
    for (i, (name, _)) in USAGE_PERIODS.iter().enumerate() {
        let st = if i == u.period {
            Style::new()
                .bg(ACCENT)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Gray)
        };
        tabs.push(Span::styled(format!(" {} {name} ", i + 1), st));
        tabs.push(Span::raw(" "));
    }
    let state = match (&u.report, u.loading) {
        (_, true) => "leyendo historiales…".to_string(),
        (Some(r), false) => format!(
            "actualizado hace {} s · leído en {:.1} s",
            r.at.elapsed().as_secs(),
            r.took.as_secs_f32()
        ),
        (None, false) => String::new(),
    };
    tabs.push(Span::styled(format!("  {state}"), Style::new().fg(DIM)));
    f.render_widget(Paragraph::new(Line::from(tabs)), head);
    f.render_widget(
        Paragraph::new(Line::styled(
            " 1-3 / ←→ periodo · ↑↓ desplazar · r recargar · Esc cerrar",
            Style::new().fg(DIM),
        )),
        foot,
    );

    let Some(s) = u.report.as_ref().and_then(|r| r.periods.get(u.period)) else {
        f.render_widget(
            Paragraph::new(Line::styled(
                " Leyendo los historiales de Claude Code, Codex, OpenCode, Gemini y Qwen…",
                Style::new().fg(DIM),
            )),
            body,
        );
        return;
    };

    let w = body.width as usize;
    let h1 = Style::new().fg(ACCENT).add_modifier(Modifier::BOLD);
    let dim = Style::new().fg(DIM);
    let mut lines: Vec<Line> = Vec::new();

    if s.total.requests == 0 {
        lines.push(Line::styled(
            " Sin uso registrado en este periodo.",
            Style::new().fg(DIM),
        ));
    } else {
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {} tokens", fmt_tokens(s.total.tokens.total())),
                Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    " · {} · {} · coste {}",
                    turan_core::usage::plural(s.total.requests, "petición", "peticiones"),
                    turan_core::usage::plural(s.total.sessions, "sesión", "sesiones"),
                    fmt_cost(&s.total)
                ),
                dim,
            ),
        ]));
        // Reparto por harness en una barra.
        let max_h = s
            .harnesses
            .iter()
            .map(|h| h.totals.tokens.total())
            .max()
            .unwrap_or(1);
        for h in &s.harnesses {
            let v = h.totals.tokens.total();
            lines.push(Line::from(vec![
                Span::styled(
                    format!("   {:<9}", h.harness),
                    Style::new().fg(Color::White),
                ),
                Span::styled(
                    bar(v, max_h, w.saturating_sub(32).min(50)),
                    Style::new().fg(ACCENT),
                ),
                Span::styled(format!(" {}", fmt_tokens(v)), dim),
            ]));
        }
    }

    if !s.limits.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled(" Límites del plan", h1));
        for l in &s.limits {
            let pct = l.current_percent();
            let color = if pct >= 90.0 {
                WAITING
            } else if pct >= 70.0 {
                WORKING
            } else {
                OK
            };
            let bw = 30usize;
            let filled = ((pct / 100.0) * bw as f64).round() as usize;
            let note = l.reset_note();
            let reset = if note.is_empty() {
                note
            } else {
                format!(" · {note}")
            };
            lines.push(Line::from(vec![
                Span::styled(
                    format!("   {:<7} {:<8} ", l.harness, l.window_label()),
                    Style::new().fg(Color::White),
                ),
                Span::styled("█".repeat(filled), Style::new().fg(color)),
                Span::styled("░".repeat(bw - filled.min(bw)), dim),
                Span::styled(format!(" {pct:.0} %{reset}"), dim),
            ]));
        }
    }

    if !s.models.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            format!(
                " {:<9} {:<26} {:>6} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9}",
                "Modelos",
                "",
                "petic.",
                "entrada",
                "salida",
                "caché lee",
                "caché esc",
                "total",
                "coste"
            ),
            h1,
        ));
        for m in &s.models {
            lines.push(Line::from(vec![
                Span::styled(format!(" {:<9} ", m.harness), dim),
                Span::styled(trunc(&m.model, 26), Style::new().fg(Color::White)),
                Span::raw(format!(
                    " {:>6} {}",
                    m.totals.requests,
                    totals_line(&m.totals)
                )),
            ]));
        }
    }

    if s.days.len() > 1 {
        lines.push(Line::raw(""));
        lines.push(Line::styled(" Por día", h1));
        let max_d = s
            .days
            .iter()
            .map(|d| d.totals.tokens.total())
            .max()
            .unwrap_or(1);
        for d in s.days.iter().rev() {
            let v = d.totals.tokens.total();
            lines.push(Line::from(vec![
                Span::styled(format!("   {} ", &d.date[5..]), dim),
                Span::styled(
                    format!(
                        "{:<width$}",
                        bar(v, max_d, w.saturating_sub(24).min(60)),
                        width = w.saturating_sub(24).min(60)
                    ),
                    Style::new().fg(ACCENT),
                ),
                Span::styled(format!(" {:>9}", fmt_tokens(v)), dim),
            ]));
        }
    }

    if !s.projects.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::styled(" Proyectos", h1));
        for p in s.projects.iter().take(15) {
            lines.push(Line::from(vec![
                Span::raw(format!("   {} ", trunc(&p.project, 34))),
                Span::styled(
                    format!("{:>9}", fmt_tokens(p.totals.tokens.total())),
                    Style::new().fg(Color::White),
                ),
                Span::styled(
                    format!(
                        "  {:>5} petic. · {}",
                        p.totals.requests,
                        p.harnesses.join(", ")
                    ),
                    dim,
                ),
            ]));
        }
    }

    if s.total.unpriced_tokens > 0 && s.total.requests > 0 {
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            " Coste: el que registra el harness o el de [prices] en config.toml.",
            dim,
        ));
    }
    for e in &s.errors {
        lines.push(Line::styled(
            format!(" aviso: {e}"),
            Style::new().fg(WORKING),
        ));
    }

    let max_scroll = (lines.len() as u16).saturating_sub(body.height);
    f.render_widget(
        Paragraph::new(lines).scroll((u.scroll.min(max_scroll), 0)),
        body,
    );
}
