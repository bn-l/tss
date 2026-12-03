//! Tabs 3 and 4: Smart and Duplicates.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_model::analysis::{CleanAction, DupeKind, DupeProgress, Safety, SmartMatch, Verdict};
use tss_model::{NodeId, TreeRead};

use crate::app::App;
use crate::ui::{self, Ink};
use crate::views::relative_path;
use crate::{strings, text};

/// A row of the Smart tab.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Section(Safety),
    Group(&'static str, Safety),
    Item(usize),
}

/// Matches below the current folder, as indices into the report.
fn in_scope(app: &App) -> Vec<usize> {
    let t = &app.demo.tree;
    app.smart_report
        .matches
        .iter()
        .enumerate()
        .filter(|(_, m)| t.is_within(m.node, app.cwd) && app.smart.filter.is_none_or(|f| m.safety <= f))
        .map(|(i, _)| i)
        .collect()
}

fn size_of(app: &App, m: &SmartMatch) -> u64 {
    app.demo.tree.disk(m.node)
}

fn rows(app: &App) -> Vec<Row> {
    let ms = &app.smart_report.matches;
    let scope = in_scope(app);
    let mut groups: Vec<((&'static str, Safety), u64)> = Vec::new();
    for &i in &scope {
        let m = &ms[i];
        let key = (m.category, m.safety);
        let s = size_of(app, m);
        match groups.iter_mut().find(|g| g.0 == key) {
            Some(g) => g.1 += s,
            None => groups.push((key, s)),
        }
    }
    groups.sort_by(|a, b| a.0.1.cmp(&b.0.1).then(b.1.cmp(&a.1)));
    let mut out = Vec::new();
    let mut section = None;
    for ((cat, safety), _) in groups {
        if section != Some(safety) {
            section = Some(safety);
            out.push(Row::Section(safety));
        }
        if app.smart.closed.contains(&safety) {
            continue;
        }
        out.push(Row::Group(cat, safety));
        if app.smart.open.contains(&(cat, safety)) {
            let mut items: Vec<usize> = scope
                .iter()
                .copied()
                .filter(|&i| ms[i].category == cat && ms[i].safety == safety)
                .collect();
            items.sort_by(|&a, &b| size_of(app, &ms[b]).cmp(&size_of(app, &ms[a])));
            out.extend(items.into_iter().map(Row::Item));
        }
    }
    out
}

fn verdict_text(v: &Verdict) -> String {
    match v {
        Verdict::Safe { idle_days } | Verdict::Stale { idle_days } => {
            strings::fill("verdict.idle", &[("age", &text::age(*idle_days as i64))])
        }
        Verdict::Level(Safety::Review) => strings::s("verdict.review").into(),
        Verdict::Level(s) => {
            let level = strings::safety(*s).to_lowercase();
            strings::fill("verdict.level", &[("level", &level)])
        }
        Verdict::InUse(p) => strings::fill("verdict.in_use", &[("process", p)]),
        Verdict::Tracked => strings::s("verdict.tracked").into(),
        Verdict::Scanning => strings::s("verdict.scanning").into(),
        Verdict::Newer { idle_days: 0 } => strings::s("verdict.changed_today").into(),
        Verdict::Newer { idle_days } => strings::fill("verdict.changed", &[("age", &text::age(*idle_days as i64))]),
        Verdict::Below(min) => strings::fill("verdict.below", &[("size", &text::size(*min))]),
    }
}

/// Ticks every suggested match once, the first time the tab opens (dfdu).
pub fn smart_preselect(app: &mut App) {
    let picks: Vec<(NodeId, u64)> = app
        .smart_report
        .matches
        .iter()
        .filter(|m| m.verdict.suggested() && !app.smart.ticked.contains(&m.node))
        .map(|m| (m.node, app.demo.tree.disk(m.node)))
        .collect();
    if picks.is_empty() {
        return;
    }
    app.smart.preselected = true;
    let n = picks.len();
    let size: u64 = picks.iter().map(|p| p.1).sum();
    app.smart.ticked.extend(picks.into_iter().map(|p| p.0));
    app.say(strings::fill(
        "smart.preselected",
        &[("count", &n), ("size", &text::size(size))],
    ));
}

pub fn draw_smart(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    ui::fill(buf, r, th.bg);
    if r.height < 5 {
        return;
    }
    let rows = rows(app);
    let ms = app.smart_report.matches.clone();
    let t = &app.demo.tree;
    let ticked_bytes: u64 = ms
        .iter()
        .filter(|m| app.smart.ticked.contains(&m.node) && t.is_within(m.node, app.cwd))
        .map(|m| t.disk(m.node))
        .sum();
    // Header.
    let hy = r.y;
    ui::fill(buf, Rect::new(r.x, hy, r.width, 2), th.panel);
    let n = ms
        .iter()
        .filter(|m| app.smart.ticked.contains(&m.node) && t.is_within(m.node, app.cwd))
        .count();
    let s = strings::fill("smart.ticked", &[("count", &n), ("size", &text::size(ticked_bytes))]);
    let x = ui::put(buf, r.x + 2, hy, &s, r.width / 2, Ink::new(th.text, th.panel).bold());
    let levels = strings::s(match app.smart.filter {
        None => "smart.levels.all",
        Some(Safety::Safe) => "smart.levels.safe",
        Some(Safety::Regenerable) => "smart.levels.regenerable",
        Some(_) => "smart.levels.review",
    });
    ui::put(
        buf,
        x + 3,
        hy,
        &strings::fill("smart.showing", &[("levels", &levels)]),
        30,
        Ink::new(th.faint, th.panel),
    );
    if let Some(p) = app.smart_report.purgeable {
        let s = format!("{} ", strings::fill("smart.purgeable", &[("size", &text::size(p))]));
        ui::put_right(buf, r.right() - 1, hy, &s, Ink::new(th.faint, th.panel));
    }
    let sub = strings::s("smart.keys");
    ui::put(
        buf,
        r.x + 2,
        hy + 1,
        sub,
        r.width.saturating_sub(4),
        Ink::new(th.faint, th.panel),
    );
    // Rows.
    let body = Rect::new(r.x, r.y + 3, r.width, r.height.saturating_sub(3));
    let h = body.height as usize;
    let cur = app.smart.cursor.min(rows.len().saturating_sub(1));
    app.smart.cursor = cur;
    if cur < app.smart.scroll {
        app.smart.scroll = cur;
    } else if cur >= app.smart.scroll + h {
        app.smart.scroll = cur + 1 - h;
    }
    let scroll = app.smart.scroll;
    app.regions.rows = Some((body, scroll));
    if rows.is_empty() {
        let msg = strings::s(if app.scanning() {
            "smart.looking"
        } else {
            "smart.nothing"
        });
        ui::put(
            buf,
            r.x + 4,
            body.y + 1,
            msg,
            r.width.saturating_sub(8),
            Ink::new(th.dim, th.bg),
        );
        return;
    }
    for (i, row) in rows.iter().enumerate().skip(scroll).take(h) {
        let y = body.y + (i - scroll) as u16;
        let sel = i == cur;
        let bg = if sel { th.chrome_hi } else { th.bg };
        ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        if sel {
            ui::put(buf, r.x, y, "▌", 1, Ink::new(th.accent, bg));
        }
        match *row {
            Row::Section(s) => {
                let open = !app.smart.closed.contains(&s);
                let total: u64 = ms
                    .iter()
                    .filter(|m| m.safety == s && t.is_within(m.node, app.cwd))
                    .map(|m| t.disk(m.node))
                    .sum();
                let x = ui::put(buf, r.x + 2, y, if open { "▾ " } else { "▸ " }, 2, Ink::new(th.dim, bg));
                ui::put(buf, x, y, strings::safety(s), 20, Ink::new(th.safety_rgb(s), bg).bold());
                ui::put_right(buf, r.right() - 2, y, &text::size(total), Ink::new(th.text, bg).bold());
            }
            Row::Group(cat, s) => {
                let open = app.smart.open.contains(&(cat, s));
                let items: Vec<&SmartMatch> = ms
                    .iter()
                    .filter(|m| m.category == cat && m.safety == s && t.is_within(m.node, app.cwd))
                    .collect();
                let total: u64 = items.iter().map(|m| t.disk(m.node)).sum();
                let all_ticked = items.iter().all(|m| app.smart.ticked.contains(&m.node));
                let some = items.iter().any(|m| app.smart.ticked.contains(&m.node));
                let x = ui::put(buf, r.x + 4, y, if open { "▾ " } else { "▸ " }, 2, Ink::new(th.dim, bg));
                let tick = if all_ticked {
                    "✓ "
                } else if some {
                    "· "
                } else {
                    "  "
                };
                let x = ui::put(buf, x, y, tick, 2, Ink::new(th.good, bg));
                let x = ui::put(buf, x, y, &format!("{cat:<30}"), 30, Ink::new(th.text, bg));
                let x = ui::put(
                    buf,
                    x,
                    y,
                    &format!("{:>10}", text::size(total)),
                    10,
                    Ink::new(th.text, bg),
                ) + 3;
                ui::put(
                    buf,
                    x,
                    y,
                    &strings::fill("smart.items", &[("count", &items.len())]),
                    12,
                    Ink::new(th.faint, bg),
                );
            }
            Row::Item(idx) => {
                let m = &ms[idx];
                let ticked = app.smart.ticked.contains(&m.node);
                let mut x = r.x + 8;
                let tick_ink = if m.safety == Safety::Protected {
                    Ink::new(th.faint, bg)
                } else {
                    Ink::new(th.good, bg).bold()
                };
                x = ui::put(
                    buf,
                    x,
                    y,
                    if ticked {
                        "✓ "
                    } else if m.safety == Safety::Protected {
                        "⊘ "
                    } else {
                        "  "
                    },
                    2,
                    tick_ink,
                );
                x = ui::put(
                    buf,
                    x,
                    y,
                    &format!("{:>9}", text::size(t.disk(m.node))),
                    9,
                    Ink::new(th.text, bg).bold(),
                ) + 2;
                let path_w = 34.min(r.width.saturating_sub(x - r.x + 40));
                let path = relative_path(t, m.node, app.cwd);
                let path = text::truncate_middle(&path, path_w as usize);
                ui::put(buf, x, y, &path, path_w, Ink::new(th.text, bg));
                x += path_w + 2;
                let ink = if m.verdict.suggested() {
                    Ink::new(th.good, bg)
                } else if matches!(m.verdict, Verdict::Tracked | Verdict::InUse(_)) {
                    Ink::new(th.error, bg)
                } else {
                    Ink::new(th.faint, bg)
                };
                let note = verdict_text(&m.verdict);
                let note_w = 22;
                let nx = ui::put(buf, x, y, &text::truncate_end(&note, note_w as usize), note_w, ink);
                let action = strings::action(&m.action);
                let ax = nx.max(x + note_w + 1);
                ui::put(
                    buf,
                    ax,
                    y,
                    &action,
                    r.right().saturating_sub(ax + 1),
                    Ink::new(th.faint, bg),
                );
            }
        }
    }
}

pub fn smart_key(app: &mut App, k: KeyEvent) {
    let rows = rows(app);
    let cur = app.smart.cursor.min(rows.len().saturating_sub(1));
    let ms = app.smart_report.matches.clone();
    match k.code {
        KeyCode::Down | KeyCode::Char('j') => app.smart.cursor = (cur + 1).min(rows.len().saturating_sub(1)),
        KeyCode::Up | KeyCode::Char('k') => app.smart.cursor = cur.saturating_sub(1),
        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => match rows.get(cur) {
            Some(Row::Section(s)) if !app.smart.closed.remove(s) => {
                app.smart.closed.insert(*s);
            }
            Some(Row::Group(c, s)) if !app.smart.open.remove(&(*c, *s)) => {
                app.smart.open.insert((*c, *s));
            }
            _ => {}
        },
        KeyCode::Left | KeyCode::Char('h') => {
            // Close the nearest open category or section above.
            for i in (0..=cur).rev() {
                match rows.get(i) {
                    Some(Row::Group(c, s)) if app.smart.open.contains(&(*c, *s)) => {
                        app.smart.open.remove(&(*c, *s));
                        app.smart.cursor = i;
                        break;
                    }
                    Some(Row::Section(s)) => {
                        app.smart.closed.insert(*s);
                        app.smart.cursor = i;
                        break;
                    }
                    _ => {}
                }
            }
        }
        KeyCode::Char(' ') => {
            let t = &app.demo.tree;
            let picks: Vec<NodeId> = match rows.get(cur) {
                Some(Row::Item(i)) => vec![ms[*i].node],
                Some(Row::Group(c, s)) => ms
                    .iter()
                    .filter(|m| m.category == *c && m.safety == *s && t.is_within(m.node, app.cwd))
                    .map(|m| m.node)
                    .collect(),
                Some(Row::Section(s)) => ms
                    .iter()
                    .filter(|m| m.safety == *s && t.is_within(m.node, app.cwd))
                    .map(|m| m.node)
                    .collect(),
                _ => vec![],
            };
            let picks: Vec<NodeId> = picks
                .into_iter()
                .filter(|n| ms.iter().any(|m| m.node == *n && m.safety < Safety::Protected))
                .collect();
            if picks.is_empty() {
                app.say(strings::s("smart.protected"));
                return;
            }
            let on = !picks.iter().all(|n| app.smart.ticked.contains(n));
            for n in picks {
                if on {
                    app.smart.ticked.insert(n);
                } else {
                    app.smart.ticked.remove(&n);
                }
            }
            if matches!(rows.get(cur), Some(Row::Item(_))) {
                app.smart.cursor = (cur + 1).min(rows.len().saturating_sub(1));
            }
        }
        KeyCode::Char('S') => {
            let before = app.smart.ticked.len();
            smart_preselect(app);
            if app.smart.ticked.len() == before {
                app.say(strings::s("smart.all_ticked"));
            }
        }
        KeyCode::Char('X') => {
            app.smart.ticked.clear();
            app.say(strings::s("smart.unticked"));
        }
        KeyCode::Char('s') => {
            app.smart.filter = match app.smart.filter {
                None => Some(Safety::Safe),
                Some(Safety::Safe) => Some(Safety::Regenerable),
                Some(Safety::Regenerable) => Some(Safety::Review),
                Some(_) => None,
            };
            app.smart.cursor = 0;
        }
        KeyCode::Char('d') => {
            let nodes: Vec<NodeId> = ms
                .iter()
                .filter(|m| app.smart.ticked.contains(&m.node) && app.demo.tree.is_within(m.node, app.cwd))
                .map(|m| m.node)
                .collect();
            if nodes.is_empty() {
                app.say(strings::s("smart.nothing_ticked"));
            } else {
                app.confirm_delete(nodes);
            }
        }
        KeyCode::Char('c') => {
            if let Some(Row::Item(i)) = rows.get(cur) {
                match &ms[*i].action {
                    CleanAction::Native(cmd) => app.say(strings::fill("smart.would_run", &[("command", cmd)])),
                    _ => app.say(strings::s("smart.no_command")),
                }
            }
        }
        _ => {}
    }
}

// ----- Duplicates -----

#[derive(Clone, Copy, Debug)]
enum DRow {
    Group(usize),
    Member(usize, usize),
}

fn dupe_rows(app: &App) -> Vec<DRow> {
    let t = &app.demo.tree;
    let mut out = Vec::new();
    for (gi, g) in app.dupe_report.groups.iter().enumerate() {
        if !g.members.iter().any(|&m| t.is_within(m, app.cwd)) {
            continue;
        }
        out.push(DRow::Group(gi));
        if app.dupes.open.contains(&g.members[0]) {
            out.extend((0..g.members.len()).map(|mi| DRow::Member(gi, mi)));
        }
    }
    out
}

pub fn draw_dupes(app: &mut App, buf: &mut Buffer, r: Rect) {
    let th = app.theme.clone();
    ui::fill(buf, r, th.bg);
    if r.height < 5 {
        return;
    }
    let d = app.dupe_report.clone();
    let t = &app.demo.tree;
    ui::fill(buf, Rect::new(r.x, r.y, r.width, 2), th.panel);
    let (head, ink) = match d.progress {
        DupeProgress::WaitingForScan => (
            strings::fill("dupes.estimate", &[("size", &text::size(d.upper_bound))]),
            Ink::new(th.warn, th.panel).bold(),
        ),
        DupeProgress::Hashing {
            candidates,
            bytes_total,
            bytes_read,
        } => (
            strings::fill(
                "dupes.hashing",
                &[
                    ("low", &text::size(d.range.0)),
                    ("high", &text::size(d.range.1)),
                    ("candidates", &text::count(candidates)),
                    ("read", &text::size(bytes_read)),
                    ("total", &text::size(bytes_total)),
                ],
            ),
            Ink::new(th.text, th.panel).bold(),
        ),
        DupeProgress::Done { bytes_read } => (
            strings::fill(
                "dupes.done",
                &[
                    ("size", &text::size(d.range.0)),
                    ("groups", &d.groups.len()),
                    ("read", &text::size(bytes_read)),
                ],
            ),
            Ink::new(th.good, th.panel).bold(),
        ),
    };
    ui::put(buf, r.x + 2, r.y, &head, r.width.saturating_sub(4), ink);
    if let DupeProgress::Hashing {
        bytes_total,
        bytes_read,
        ..
    } = d.progress
    {
        ui::bar(
            buf,
            r.x + 2,
            r.y + 1,
            30.min(r.width - 4),
            bytes_read as f64 / bytes_total.max(1) as f64,
            th.accent,
            th.bg,
        );
        ui::put(
            buf,
            r.x + 34,
            r.y + 1,
            strings::s("dupes.lockstep"),
            r.width.saturating_sub(36),
            Ink::new(th.faint, th.panel),
        );
    } else {
        ui::put(
            buf,
            r.x + 2,
            r.y + 1,
            strings::s("dupes.keys"),
            r.width.saturating_sub(4),
            Ink::new(th.faint, th.panel),
        );
    }
    if app.theme.style.dupes != crate::theme::DupesView::List {
        crate::views_dupes::draw(app, buf, Rect::new(r.x, r.y + 3, r.width, r.height.saturating_sub(3)));
        return;
    }
    let rows = dupe_rows(app);
    let body = Rect::new(r.x, r.y + 3, r.width, r.height.saturating_sub(3));
    let h = body.height as usize;
    let cur = app.dupes.cursor.min(rows.len().saturating_sub(1));
    app.dupes.cursor = cur;
    if cur < app.dupes.scroll {
        app.dupes.scroll = cur;
    } else if cur >= app.dupes.scroll + h {
        app.dupes.scroll = cur + 1 - h;
    }
    let scroll = app.dupes.scroll;
    app.regions.rows = Some((body, scroll));
    if rows.is_empty() {
        let msg = strings::s(match d.progress {
            DupeProgress::Done { .. } => "dupes.none",
            _ => "dupes.waiting",
        });
        ui::put(
            buf,
            r.x + 4,
            body.y + 1,
            msg,
            r.width.saturating_sub(8),
            Ink::new(th.dim, th.bg),
        );
        return;
    }
    for (i, row) in rows.iter().enumerate().skip(scroll).take(h) {
        let y = body.y + (i - scroll) as u16;
        let sel = i == cur;
        let bg = if sel { th.chrome_hi } else { th.bg };
        ui::fill(buf, Rect::new(r.x, y, r.width, 1), bg);
        if sel {
            ui::put(buf, r.x, y, "▌", 1, Ink::new(th.accent, bg));
        }
        match *row {
            DRow::Group(gi) => {
                let g = &d.groups[gi];
                let open = app.dupes.open.contains(&g.members[0]);
                let mut x = ui::put(buf, r.x + 2, y, if open { "▾ " } else { "▸ " }, 2, Ink::new(th.dim, bg));
                let size_ink = if g.already_clones {
                    Ink::new(th.faint, bg)
                } else {
                    Ink::new(th.text, bg).bold()
                };
                x = ui::put(buf, x, y, &format!("{:>9}", text::size(g.reclaimable)), 9, size_ink) + 3;
                let kind = format!(
                    "{} ×{}",
                    strings::s(if g.kind == DupeKind::Folder {
                        "dupes.folder"
                    } else {
                        "dupes.file"
                    }),
                    g.members.len()
                );
                let kind_ink = if g.kind == DupeKind::Folder {
                    Ink::new(th.accent, bg)
                } else {
                    Ink::new(th.dim, bg)
                };
                x = ui::put(buf, x, y, &format!("{kind:<10}"), 10, kind_ink) + 1;
                let name = text::sanitize(t.name(g.members[g.original]));
                let w = r.right().saturating_sub(x + 34);
                ui::put(
                    buf,
                    x,
                    y,
                    &text::truncate_middle(&name, w as usize),
                    w,
                    Ink::new(th.text, bg),
                );
                let note = if g.already_clones {
                    strings::s("dupes.clones").to_string()
                } else {
                    strings::fill("dupes.each", &[("size", &text::size(g.size))])
                };
                ui::put_right(buf, r.right() - 2, y, &note, Ink::new(th.faint, bg));
            }
            DRow::Member(gi, mi) => {
                let g = &d.groups[gi];
                let m = g.members[mi];
                let x = r.x + 8;
                let star = if mi == g.original { "★ " } else { "  " };
                let x = ui::put(buf, x, y, star, 2, Ink::new(th.accent, bg));
                let path = relative_path(t, m, t.root());
                let w = r.right().saturating_sub(x + 24);
                ui::put(
                    buf,
                    x,
                    y,
                    &text::truncate_middle(&format!("~/{path}"), w as usize),
                    w,
                    Ink::new(if mi == g.original { th.text } else { th.dim }, bg),
                );
                let days = (tss_demo::DEMO_NOW - t.mtime(m)) / 86_400;
                ui::put_right(
                    buf,
                    r.right() - 2,
                    y,
                    &strings::fill("dupes.modified", &[("age", &text::age(days))]),
                    Ink::new(th.faint, bg),
                );
            }
        }
    }
}

pub fn dupes_key(app: &mut App, k: KeyEvent) {
    if crate::views_dupes::key(app, k) {
        return;
    }
    let rows = dupe_rows(app);
    let cur = app.dupes.cursor.min(rows.len().saturating_sub(1));
    match k.code {
        KeyCode::Down | KeyCode::Char('j') => app.dupes.cursor = (cur + 1).min(rows.len().saturating_sub(1)),
        KeyCode::Up | KeyCode::Char('k') => app.dupes.cursor = cur.saturating_sub(1),
        KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Right | KeyCode::Char('l') => match rows.get(cur) {
            Some(DRow::Group(gi)) => {
                let first = app.dupe_report.groups[*gi].members[0];
                if !app.dupes.open.remove(&first) {
                    app.dupes.open.insert(first);
                }
            }
            Some(DRow::Member(..)) | None => {}
        },
        KeyCode::Char('R') => app.say(strings::s("dupes.reference")),
        KeyCode::Char('d') => app.say(strings::s("dupes.replace")),
        _ => {}
    }
}
