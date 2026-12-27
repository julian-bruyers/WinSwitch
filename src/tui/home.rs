use super::*;
use ratatui::{
    Frame,
    layout::{Constraint as C, Layout, Rect},
    style::{Color, Style, Stylize},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Cell, Clear, List, ListState, Paragraph, Row, Table, TableState, Wrap,
    },
};
const RED: Color = Color::Rgb(186, 7, 19);
const GOLD: Color = Color::Rgb(255, 209, 102);
fn rates(app: &App, d: &Adapter) -> String {
    let Some(old) = app.previous.iter().find(|r| r.guid == d.guid) else {
        return String::new();
    };
    if !d.connected || !old.connected {
        return String::new();
    }
    let fmt =
        |a, b| devices::rate(a, b, app.seconds).map_or_else(|| "-".into(), |v| format!("{v:.1}"));
    format!(
        "{:>8} {:>8}",
        fmt(d.received, old.received),
        fmt(d.sent, old.sent)
    )
}
fn state(app: &App) -> String {
    if app.job.is_some() {
        return "WORKING".into();
    }
    if let Some(j) = &app.saved {
        if j.session.pending.is_none() && app.host.as_ref().is_some_and(|h| h.degraded()) {
            return "DEGRADED".into();
        }
        if !app.live {
            return "SAVED / VERIFY".into();
        }
        if j.session.pending.is_some() {
            return "STARTING".into();
        }
        if app
            .adapters
            .iter()
            .any(|d| j.session.profile.members().contains(&d.guid) && !d.connected)
        {
            return "LINK DOWN".into();
        }
        let elapsed =
            j.id.split_once('-')
                .and_then(|(_, v)| v.parse::<u128>().ok())
                .map(|v| {
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos()
                        .saturating_sub(v)
                        / 1_000_000_000
                })
                .unwrap_or_default();
        return format!(
            "ACTIVE  {:02}:{:02}:{:02}",
            elapsed / 3600,
            elapsed / 60 % 60,
            elapsed % 60
        );
    }
    if app.installed {
        "AUTOSTART SET".into()
    } else {
        "SETUP".into()
    }
}

fn role(app: &App, d: &Adapter) -> (&'static str, Color) {
    if app.profile.uplink == d.guid {
        ("Uplink", GOLD)
    } else if app.profile.ports.contains(&d.guid) {
        ("Port", Color::Green)
    } else {
        ("Off", Color::DarkGray)
    }
}

fn bar(f: &mut Frame, line: Rect, left: &str, middle: &str, right: &str) {
    let area = Rect::new(line.x + 1, line.y, line.width.saturating_sub(2), 1);
    f.render_widget(Block::default().bg(RED).white().bold(), line);
    f.render_widget(Paragraph::new(left), area);
    f.render_widget(Paragraph::new(right).right_aligned(), area);
    if 2 * (left.len().max(right.len()) + 1) + middle.len() <= area.width as usize {
        let w = middle.len() as u16;
        f.render_widget(
            Paragraph::new(middle),
            Rect::new(area.x + (area.width - w) / 2, area.y, w, 1),
        );
    }
}

fn chrome(f: &mut Frame, a: &App, title: Rect, path: Rect, footer: Rect) {
    let heading = if a.help { "HELP".to_owned() } else { state(a) };
    bar(
        f,
        title,
        crate::DISPLAY_NAME,
        &format!("> {heading} <"),
        &format!("v{}", crate::VERSION),
    );
    let mut spans = vec![Span::raw(" ")];
    for (i, label) in ["Configure Devices", "Select Mode", "Review"]
        .iter()
        .enumerate()
    {
        if i > 0 {
            spans.push(" › ".dark_gray());
        }
        let style = match i.cmp(&(a.step as usize)) {
            std::cmp::Ordering::Less => Style::new().green(),
            std::cmp::Ordering::Equal => Style::new().cyan().bold().underlined(),
            std::cmp::Ordering::Greater => Style::new().dark_gray(),
        };
        spans.push(Span::styled(*label, style));
    }
    f.render_widget(Line::from(spans), path);
    let left = match (
        a.step,
        a.help || a.saved.is_some() || a.job.is_some(),
        footer.width,
    ) {
        (_, _, w) if a.saved.is_some() && !a.help && a.job.is_none() => {
            if w >= 56 {
                "[Q] Quit  [R] Retry DHCP  [D] Diagnostics"
            } else {
                "[Q] Quit  [R] DHCP  [D] Details"
            }
        }
        (_, true, _) | (Step::Review, _, _) => "[Q] Quit",
        (Step::Mode, _, _) => "[Q] Quit  [Space] Toggle mode",
        (_, _, 66..) => "[Q] Quit  [U] Set device as uplink  [Space] Toggle mode",
        (_, _, 52..) => "[Q] Quit  [U] Uplink  [Space] Toggle mode",
        _ => "[Q] Quit  [U] Uplink  [Space] Mode",
    };
    bar(f, footer, left, "", "[?] Help");
}

fn panel(title: &str) -> Block<'_> {
    Block::bordered()
        .title(title)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().dark_gray())
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width.saturating_sub(2));
    let h = height.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn modes(f: &mut Frame, a: &App, area: Rect) {
    let area = centered(area, 43, 8);
    let menu = Rect::new(area.x, area.y, area.width, 5);
    let labels = Mode::ALL.map(|mode| format!(" {}", mode.label()));
    let list = List::new(labels)
        .block(panel("Select Mode"))
        .highlight_symbol(" › ")
        .highlight_style(Style::new().white().bg(RED).bold());
    let mut state = ListState::default().with_selected(Mode::ALL.iter().position(|m| *m == a.mode));
    f.render_stateful_widget(list, menu, &mut state);
    let hint = Rect::new(area.x, area.y + 6, area.width, 2);
    f.render_widget(
        Paragraph::new(a.mode.description())
            .centered()
            .dark_gray()
            .wrap(Wrap { trim: true }),
        hint,
    );
}

const INLINE_DETAILS: u16 = 64;

fn adapter_id(d: &Adapter) -> String {
    if d.index == 0 {
        "—".into()
    } else {
        format!("#{}", d.index)
    }
}

// Wrap model names at word boundaries. Long identifiers may contain wide
// characters, so use terminal cells rather than bytes for the remaining width.
fn device_name(name: &str, width: usize) -> Vec<Line<'_>> {
    if name.is_empty() {
        return vec![Line::raw("—")];
    }
    if Line::raw(name).width() <= width {
        return vec![Line::raw(name)];
    }
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut used = 0;
    for token in name.split_whitespace() {
        let word = Line::raw(token);
        let word_width = word.width();
        if used > 0 && used + 1 + word_width > width {
            lines.push(Line::raw(std::mem::take(&mut line)));
            used = 0;
        }
        if used > 0 {
            line.push(' ');
            used += 1;
        }
        if word_width <= width {
            line.push_str(token);
            used += word_width;
            continue;
        }
        for g in word.styled_graphemes(Style::default()) {
            let cells = Line::raw(g.symbol).width();
            if used + cells > width {
                lines.push(Line::raw(std::mem::take(&mut line)));
                used = 0;
            }
            line.push_str(g.symbol);
            used += cells;
        }
    }
    lines.push(Line::raw(line));
    lines
}

fn devices(f: &mut Frame, a: &App, body: Rect) {
    let inline = body.width >= INLINE_DETAILS;
    let mut traffic = body.width >= 78;
    let [_, table, details] = Layout::vertical([
        C::Length(1),
        C::Min(3),
        C::Length(if inline || a.adapters.is_empty() {
            0
        } else {
            3
        }),
    ])
    .areas(body);
    let mut widths = vec![C::Length(3)];
    let mut labels = vec!["", "ETHERNET"];
    let mut model_width = 0;
    if inline {
        let alias = a
            .adapters
            .iter()
            .map(|d| Line::raw(&*d.name).width())
            .max()
            .unwrap_or(0)
            .clamp(10, (body.width as usize / 6).min(24)) as u16;
        let kind = a
            .adapters
            .iter()
            .map(|d| d.bus.len())
            .max()
            .unwrap_or(0)
            .clamp(4, 7) as u16;
        let id = a
            .adapters
            .iter()
            .map(|d| adapter_id(d).len())
            .max()
            .unwrap_or(0)
            .max(3) as u16;
        // Reserve one gap between each pair of columns, including the marker.
        let fixed = 3 + alias + kind + id + 10 + 7 + 6;
        traffic &= body.width >= fixed + 19 + 12;
        model_width = (body.width - fixed - if traffic { 19 } else { 0 }) as usize;
        widths.extend([C::Length(alias), C::Fill(1), C::Length(kind), C::Length(id)]);
        labels.extend(["DEVICE", "TYPE", "ID"]);
    } else {
        widths.push(C::Fill(1));
    }
    widths.extend([C::Length(10), C::Length(7)]);
    labels.extend(["LINK", "ROLE"]);
    if traffic {
        widths.push(C::Length(18));
        labels.push("  RX / TX   Mbit/s")
    }
    let rows = a.adapters.iter().enumerate().map(|(i, d)| {
        let (role, color) = role(a, d);
        let mut cells = vec![
            Cell::from(if i == a.selected { " ›" } else { "" }),
            Cell::from(d.name.as_str()).fg(color),
        ];
        let mut height = 1;
        if inline {
            let model = device_name(&d.description, model_width);
            height = model.len().min(table.height.saturating_sub(1) as usize) as u16;
            cells.extend([
                Cell::from(ratatui::text::Text::from(model)),
                Cell::from(d.bus.as_str()),
                Cell::from(adapter_id(d)),
            ]);
        }
        cells.extend([Cell::from(d.link()), Cell::from(role).fg(color).bold()]);
        if traffic {
            cells.push(Cell::from(rates(a, d)));
        }
        Row::new(cells).height(height)
    });
    let mut selection = TableState::default().with_selected(Some(a.selected));
    f.render_stateful_widget(
        Table::new(rows, widths)
            .header(Row::new(labels).dark_gray().bold())
            .row_highlight_style(Style::new().bg(Color::Rgb(50, 53, 63)).bold()),
        table,
        &mut selection,
    );
    if a.adapters.is_empty() {
        f.render_widget(
            Paragraph::new(" No physical Ethernet adapters found").dark_gray(),
            Rect::new(table.x, table.y + 1, table.width, 1),
        );
    } else if !inline && let Some(d) = a.adapters.get(a.selected) {
        let text = format!(" {}  /  {}  /  {}", d.bus, adapter_id(d), d.description);
        f.render_widget(
            Paragraph::new(text).dark_gray().wrap(Wrap { trim: true }),
            details,
        );
    }
}

pub(super) fn review_fits(a: &App, width: u16, height: u16) -> bool {
    width >= 58 && height as usize >= 12 + a.profile.members().len()
}

fn review(f: &mut Frame, a: &App, area: Rect) {
    if !review_fits(a, f.area().width, f.area().height) {
        f.render_widget(
            Paragraph::new("Enlarge the terminal to review all ports.")
                .centered()
                .yellow(),
            area,
        );
        return;
    }
    let width = area.width.saturating_sub(4).min(84);
    let rect = centered(area, width, a.profile.members().len() as u16 + 7);
    let mut lines = vec![
        Line::from(vec![" Mode     ".dark_gray(), a.mode.label().bold()]),
        Line::from(format!(" {}", a.mode.description())).dark_gray(),
        Line::raw(""),
    ];
    for id in std::iter::once(&a.profile.uplink).chain(&a.profile.ports) {
        if let Some(d) = a.adapters.iter().find(|d| d.guid == *id) {
            let (role, color) = role(a, d);
            lines.push(Line::from(format!(" {role:<8} #{:<5} {}", d.index, d.name)).fg(color));
        } else {
            lines.push(Line::from(format!(" Missing  {id}")).red());
        }
    }
    lines.push(Line::raw(""));
    lines.push(" DHCP required. Avoid loops. Link may drop briefly.".into());
    f.render_widget(Paragraph::new(lines).block(panel("Review")), rect);
}

fn help(f: &mut Frame, area: Rect) {
    let rect = centered(area, 62, 10);
    f.render_widget(Clear, rect);
    f.render_widget(
        Paragraph::new(vec![
            Line::raw(" [U]      Set device as uplink"),
            Line::raw(" [Space]  Toggle port or cycle switch mode"),
            Line::raw(" [Q]      Quit"),
            Line::raw(" [?]      Show or hide help"),
            Line::raw(""),
            Line::raw(" Use ↑↓ to select. Enter advances or starts."),
            Line::raw(" Esc returns to the previous step."),
        ])
        .block(panel("Help")),
        rect,
    );
}

fn network(f: &mut Frame, a: &App, h: &crate::bridge::host::Host, area: Rect) {
    use crate::bridge::host::HostIpv4State::*;
    if let Some(text) = &a.details {
        let text = format!(
            "MAC  {}    Uplink up  {}\n{text}\n{}",
            h.mac,
            h.uplink_connected,
            h.recovery.last_error.as_deref().unwrap_or("")
        );
        f.render_widget(
            Paragraph::new(text)
                .wrap(Wrap { trim: true })
                .block(panel("Diagnostics  [D] Close")),
            area,
        );
        return;
    }
    let rows = if area.height >= 11 { 4 } else { 2 };
    let [table, info] = Layout::vertical([C::Min(6), C::Length(rows)]).areas(area);
    devices(f, a, table);
    let ip = match h.ipv4.state {
        LinkLocalOnly => "APIPA".to_owned(),
        s => format!("{s:?}"),
    };
    let dhcp = if h.recovery.in_progress {
        format!("Retrying ({}/3)", h.recovery.attempts)
    } else if !h.ipv4.dhcp_enabled {
        "Disabled".into()
    } else if h.ipv4.state == Ready {
        "OK".into()
    } else if h.recovery.attempts == 3 {
        "Failed (3/3)".into()
    } else if !h.ipv4.expected {
        "Optional".into()
    } else {
        format!("Waiting ({}/3)", h.recovery.attempts)
    };
    let v6 = if h.ipv6.available && h.ipv6.default_route {
        "Available"
    } else if h.ipv6.available {
        "Local only"
    } else if h.ipv6.discovery_attempts > 0 && h.ipv6.discovery_attempts < 3 {
        "Discovering"
    } else {
        "Unavailable"
    };
    let color = if h.degraded() { GOLD } else { Color::Green };
    let lines = if rows == 4 {
        vec![
            Line::raw(format!(" IPv4       {:<19} {ip}", h.cidr())).fg(color),
            Line::raw(format!(" Gateway    {}", h.gateway())),
            Line::raw(format!(" DHCP       {dhcp}")),
            Line::raw(format!(" IPv6       {v6}")),
        ]
    } else {
        vec![
            Line::raw(format!(" IPv4 {}  GW {}", h.cidr(), h.gateway())).fg(color),
            Line::raw(format!(" DHCP {dhcp}  IPv6 {v6}")),
        ]
    };
    f.render_widget(Paragraph::new(lines), info);
}
pub(super) fn draw(f: &mut Frame, a: &App) {
    let area = f.area();
    if area.width < 46 || area.height < 14 {
        f.render_widget(
            Paragraph::new("WinSwitch | Enlarge to 46 x 14\n[Q] Quit"),
            area,
        );
        return;
    }
    let [title, path, body, hint, footer] = Layout::vertical([
        C::Length(1),
        C::Length(1),
        C::Min(8),
        C::Length(2),
        C::Length(1),
    ])
    .areas(area);
    chrome(f, a, title, path, footer);
    if a.help {
        help(f, body);
        return;
    }
    match a.step {
        Step::Mode => modes(f, a, body),
        Step::Review if a.saved.is_none() => review(f, a, body),
        _ if a.host.is_some() => network(f, a, a.host.as_ref().unwrap(), body),
        _ => devices(f, a, body),
    }
    let warning = a.worker_error.as_ref().or(a.verification_error.as_ref());
    let (note, color) = if a.job.is_some() {
        (a.message.clone(), GOLD)
    } else if let Some(msg) = warning {
        (msg.clone(), GOLD)
    } else if !a.message.is_empty() {
        (a.message.clone(), GOLD)
    } else if a.host.as_ref().is_some_and(|h| h.degraded()) {
        (
            "Check host connectivity. Use [D] Diagnostics or WinSwitch restore.".into(),
            GOLD,
        )
    } else if a.saved.is_some() {
        (
            format!(
                "{}   /   Auto-reconnect on   /   {}",
                a.mode.label(),
                a.mode.description()
            ),
            Color::DarkGray,
        )
    } else {
        (
            match a.step {
                Step::Devices => "Choose an uplink and at least one port. Press Enter to continue.",
                Step::Mode => "Press Enter to review. Esc goes back.",
                Step::Review if !a.admin => "Press Enter to reopen as administrator and confirm.",
                Step::Review => "Press Enter to start. Esc goes back.",
            }
            .to_owned(),
            GOLD,
        )
    };
    f.render_widget(
        Paragraph::new(format!(" {note}"))
            .fg(color)
            .wrap(Wrap { trim: false }),
        hint,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
    fn line(b: &Buffer, y: u16) -> String {
        (0..b.area.width).map(|x| b[(x, y)].symbol()).collect()
    }

    #[test]
    fn device_details_move_with_the_terminal_width() {
        let mut a = App {
            adapters: vec![
                Adapter {
                    name: "Ethernet 4".into(),
                    description: "ASIX USB to Gigabit Ethernet Family Adapter".into(),
                    bus: "USB".into(),
                    index: 14,
                    ..Default::default()
                },
                Adapter {
                    name: "Ethernet 2".into(),
                    description: "Realtek Gaming 2.5GbE Family Controller".into(),
                    bus: "PCIe".into(),
                    index: 22,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        for w in [46, 63, 64, 77, 78, 80, 120, 165] {
            let mut t = Terminal::new(TestBackend::new(w, 24)).unwrap();
            for selected in 0..2 {
                a.selected = selected;
                t.draw(|f| draw(f, &a)).unwrap();
                let b = t.backend().buffer();
                let header = line(b, 3);
                let rows = (4..18).map(|y| line(b, y)).collect::<Vec<_>>();
                let bottom = (18..21).map(|y| line(b, y)).collect::<String>();
                assert_eq!(header.contains("RX / TX"), w >= 78);
                if w < 64 {
                    assert!(!header.contains("DEVICE"));
                    assert!(rows.iter().all(|row| !row.contains('#')));
                    let d = &a.adapters[selected];
                    assert!(bottom.contains(&d.bus) && bottom.contains(&adapter_id(d)));
                    assert!(bottom.contains(d.description.split_whitespace().next().unwrap()));
                } else {
                    assert!(
                        header.contains("DEVICE")
                            && header.contains("TYPE")
                            && header.contains("ID")
                    );
                    assert!(bottom.trim().is_empty());
                    for d in &a.adapters {
                        let row = rows.iter().find(|line| line.contains(&d.name)).unwrap();
                        assert!(
                            row.contains(&d.bus) && row.contains(&adapter_id(d)),
                            "{w}: {row}"
                        );
                        assert!(row.contains(d.description.split_whitespace().next().unwrap()));
                        if w >= 120 {
                            assert!(row.contains(&d.description));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn model_wrap_preserves_wide_characters() {
        let lines = device_name("Gigabit 網路介面卡", 8);
        assert!(lines.iter().all(|line| line.width() <= 8));
        assert_eq!(
            lines.iter().map(ToString::to_string).collect::<String>(),
            "Gigabit網路介面卡"
        );
    }

    #[test]
    fn chrome_and_colors_match_roles() {
        let mut a = App {
            adapters: (1..=3)
                .map(|i| Adapter {
                    guid: format!("id{i}"),
                    name: format!("Ethernet {i}"),
                    enabled: true,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        a.profile.select_uplink("id1".into());
        a.profile.toggle("id2".into());
        for w in [46, 52, 65, 66, 80, 165] {
            let mut t = Terminal::new(TestBackend::new(w, 24)).unwrap();
            t.draw(|f| draw(f, &a)).unwrap();
            let b = t.backend().buffer();
            let title = line(b, 0);
            assert!(
                title.starts_with(" WinSwitch")
                    && title.ends_with(&format!("v{} ", crate::VERSION))
            );
            assert_eq!(title.find("> SETUP <"), Some((w as usize - 9) / 2));
            let footer = line(b, 23);
            assert!(
                footer.starts_with(" [Q] Quit  [U]") && footer.ends_with("[?] Help "),
                "{footer}"
            );
            assert!(footer.contains("[Space]"));
            assert_eq!(
                line(b, 1).trim(),
                "Configure Devices › Select Mode › Review"
            );
            for (i, color) in [GOLD, Color::Green, Color::DarkGray]
                .into_iter()
                .enumerate()
            {
                let y = 4 + i as u16;
                let text = line(b, y);
                let name = text.chars().position(|c| c == 'E').unwrap() as u16;
                assert_eq!(b[(name, y)].fg, color);
            }
        }
    }

    #[test]
    fn mode_and_review_are_distinct_screens() {
        let mut a = App {
            step: Step::Mode,
            mode: Mode::Background,
            ..App::default()
        };
        let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
        t.draw(|f| draw(f, &a)).unwrap();
        let b = t.backend().buffer();
        for label in Mode::ALL.map(Mode::label) {
            assert!((0..24).any(|y| line(b, y).contains(label)));
        }
        let selected = (0..24)
            .find(|&y| line(b, y).contains("This Session (Background)"))
            .unwrap();
        assert_eq!(b[(21, selected)].bg, RED);
        a.step = Step::Review;
        t.draw(|f| draw(f, &a)).unwrap();
        let b = t.backend().buffer();
        assert!((0..24).any(|y| line(b, y).contains("This Session (Background)")));
        assert!(!(0..24).any(|y| line(b, y).contains("Temporary")));
        assert!(!line(b, 23).contains("Space"));
    }
}
