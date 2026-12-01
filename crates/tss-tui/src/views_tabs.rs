//! Tabs 3 and 4: Smart (dfdu's cleanup view, plus goal mode) and Duplicates.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tss_model::analysis::{CleanAction, DupeKind, DupeProgress, Safety, SmartMatch, Verdict};
use tss_model::{NodeId, TreeRead};

use crate::app::{App, Tab};
use crate::text;
use crate::ui::{self, Ink};
use crate::views::relative_path;

const GIB: u64 = 1 << 30;

/// A row of the Smart tab.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Row {
    Section(Safety),
    Group(&'static str, Safety),
    Item(usize),
    /// Goal mode: the line between what may be ticked and what needs review.
    Divider,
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

/// GreedyDual-Size shaped priority: cost to get it back per byte freed,
/// raised by recent use. Lower goes first.
fn priority(app: &App, m: &SmartMatch) -> f64 {
    let recent = 1.0 + 12.0 * (-(m.idle_days as f64) / 7.0).exp();
    m.cost_secs * recent / (size_of(app, m).max(1) as f64 / GIB as f64)
}

fn rows(app: &App) -> Vec<Row> {
    let ms = &app.smart_report.matches;
    let scope = in_scope(app);
    if app.smart.goal.is_some() {
        let mut ranked: Vec<usize> = scope.clone();
        ranked.sort_by(|&a, &b| priority(app, &ms[a]).total_cmp(&priority(app, &ms[b])));
        let (ok, review): (Vec<usize>, Vec<usize>) = ranked.into_iter().partition(|&i| ms[i].safety < Safety::Review);
        let mut out: Vec<Row> = ok.into_iter().map(Row::Item).collect();
        if !review.is_empty() {
            out.push(Row::Divider);
            out.extend(review.into_iter().map(Row::Item));
        }
        return out;
    }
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
        Verdict::Safe { idle_days } | Verdict::Stale { idle_days } => format!("idle {}", text::age(*idle_days as i64)),
        Verdict::Level(Safety::Review) => "look before deleting".into(),
        Verdict::Level(s) => format!("{} only", s.label().to_lowercase()),
        Verdict::InUse(p) => format!("in use by {p}"),
        Verdict::Tracked => "tracked by git".into(),
        Verdict::Scanning => "still scanning".into(),
        Verdict::Newer { idle_days: 0 } => "changed today".into(),
        Verdict::Newer { idle_days } => format!("changed {} ago", text::age(*idle_days as i64)),
        Verdict::Below(min) => format!("below {}", text::size(*min)),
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
    app.say(format!(
        "Ticked {n} suggested item{} ({}) · X unticks all",
        if n == 1 { "" } else { "s" },
        text::size(size)
    ));
}

fn goal_fill(app: &mut App, goal: u64) {
    let ms = app.smart_report.matches.clone();
    let mut order: Vec<usize> = in_scope(app);
    order.sort_by(|&a, &b| priority(app, &ms[a]).total_cmp(&priority(app, &ms[b])));
    app.smart.ticked.clear();
    let mut sum = 0;
    for i in order {
        if sum >= goal {
            break;
        }
        let m = &ms[i];
        if m.verdict.suggested() {
            app.smart.ticked.insert(m.node);
            sum += app.demo.tree.disk(m.node);
        }
    }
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
    if let Some(goal) = app.smart.goal {
        let mut x = ui::put(buf, r.x + 2, hy, "Goal  ", 6, Ink::new(th.faint, th.panel));
        x = ui::put(
            buf,
            x,
            hy,
            &format!("free {}", text::size(goal)),
            16,
            Ink::new(th.text, th.panel).bold(),
        ) + 2;
        ui::bar(buf, x, hy, 24, ticked_bytes as f64 / goal.max(1) as f64, th.good, th.bg);
        x += 26;
        let note = if ticked_bytes >= goal {
            format!("{} ticked, all low regret", text::size(ticked_bytes))
        } else {
            format!(
                "{} of {} ticked: short by {}",
                text::size(ticked_bytes),
                text::size(goal),
                text::size(goal - ticked_bytes)
            )
        };
        ui::put(
            buf,
            x,
            hy,
            &note,
            r.right().saturating_sub(x + 1),
            Ink::new(th.dim, th.panel),
        );
    } else {
        let n = ms
            .iter()
            .filter(|m| app.smart.ticked.contains(&m.node) && t.is_within(m.node, app.cwd))
            .count();
        let s = format!("{n} ticked · {}", text::size(ticked_bytes));
        let x = ui::put(buf, r.x + 2, hy, &s, r.width / 2, Ink::new(th.text, th.panel).bold());
        let levels = match app.smart.filter {
            None => "all levels",
            Some(Safety::Safe) => "safe only",
            Some(Safety::Regenerable) => "safe and regenerable",
            Some(_) => "up to review",
        };
        ui::put(
            buf,
            x + 3,
            hy,
            &format!("showing {levels}"),
            30,
            Ink::new(th.faint, th.panel),
        );
    }
    if let Some(p) = app.smart_report.purgeable {
        let s = format!("purgeable {}: macOS frees this itself ", text::size(p));
        ui::put_right(buf, r.right() - 1, hy, &s, Ink::new(th.faint, th.panel));
    }
    let sub = "dfdu's rules and verdicts · d cleans what is ticked · c runs the tool's own command";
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
        let msg = if app.scanning() {
            "Looking for things to clean up as the scan finds them…"
        } else {
            "Nothing to clean up below this folder."
        };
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
    let goal_mode = app.smart.goal.is_some();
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
                ui::put(buf, x, y, s.label(), 20, Ink::new(th.safety_rgb(s), bg).bold());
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
                    &format!("{} item{}", items.len(), if items.len() == 1 { "" } else { "s" }),
                    12,
                    Ink::new(th.faint, bg),
                );
            }
            Row::Divider => {
                let s = "── needs review: never ticked by the goal ";
                let x = ui::put(buf, r.x + 2, y, s, r.width, Ink::new(th.warn, bg));
                for xx in x..r.right().saturating_sub(2) {
                    ui::put(buf, xx, y, "─", 1, Ink::new(th.warn, bg));
                }
            }
            Row::Item(idx) => {
                let m = &ms[idx];
                let ticked = app.smart.ticked.contains(&m.node);
                let indent = if goal_mode { 2 } else { 8 };
                let mut x = r.x + indent;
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
                if goal_mode {
                    x = ui::put(
                        buf,
                        x,
                        y,
                        &format!("{:<12}", m.safety.label().to_lowercase()),
                        12,
                        Ink::new(th.safety_rgb(m.safety), bg),
                    );
                }
                let path_w = if goal_mode { 40 } else { 34 }.min(r.width.saturating_sub(x - r.x + 40));
                let path = relative_path(t, m.node, app.cwd);
                let path = text::truncate_middle(&path, path_w as usize);
                ui::put(buf, x, y, &path, path_w, Ink::new(th.text, bg));
                x += path_w + 2;
                let (note, ink) = if goal_mode {
                    (m.why.clone(), Ink::new(th.dim, bg))
                } else {
                    let ink = if m.verdict.suggested() {
                        Ink::new(th.good, bg)
                    } else if matches!(m.verdict, Verdict::Tracked | Verdict::InUse(_)) {
                        Ink::new(th.error, bg)
                    } else {
                        Ink::new(th.faint, bg)
                    };
                    (verdict_text(&m.verdict), ink)
                };
                let note_w = if goal_mode { r.right().saturating_sub(x + 2) } else { 22 };
                let nx = ui::put(buf, x, y, &text::truncate_end(&note, note_w as usize), note_w, ink);
                if !goal_mode {
                    let action = match &m.action {
                        CleanAction::Native(cmd) => cmd.clone(),
                        a => a.label().to_string(),
                    };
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
}

pub fn smart_key(app: &mut App, k: KeyEvent) {
    let rows = rows(app);
    let cur = app.smart.cursor.min(rows.len().saturating_sub(1));
    let ms = app.smart_report.matches.clone();
    match k.code {
        KeyCode::Down | KeyCode::Char('j') => app.smart.cursor = (cur + 1).min(rows.len().saturating_sub(1)),
        KeyCode::Up | KeyCode::Char('k') => app.smart.cursor = cur.saturating_sub(1),
        KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => match rows.get(cur) {
            Some(Row::Section(s)) => {
                if !app.smart.closed.remove(s) {
                    app.smart.closed.insert(*s);
                }
            }
            Some(Row::Group(c, s)) => {
                if !app.smart.open.remove(&(*c, *s)) {
                    app.smart.open.insert((*c, *s));
                }
            }
            Some(Row::Item(i)) => {
                let n = ms[*i].node;
                if let Some(p) = app.demo.tree.parent(n) {
                    app.tab = Tab::Tree;
                    app.set_cwd(p, Some(n));
                }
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
                app.say("protected: cannot be ticked");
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
                app.say("every suggested item is ticked already");
            }
        }
        KeyCode::Char('X') => {
            app.smart.ticked.clear();
            app.say("unticked everything");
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
        KeyCode::Char('g') => {
            if app.smart.goal.is_some() {
                app.smart.goal = None;
                app.say("goal mode off");
            } else {
                app.smart.goal = Some(20 * GIB);
                goal_fill(app, 20 * GIB);
                app.smart.cursor = 0;
            }
        }
        KeyCode::Char('+') | KeyCode::Char('=') if app.smart.goal.is_some() => {
            let g = app.smart.goal.unwrap_or(0) + 5 * GIB;
            app.smart.goal = Some(g);
            goal_fill(app, g);
        }
        KeyCode::Char('-') if app.smart.goal.is_some() => {
            let g = app.smart.goal.unwrap_or(0).saturating_sub(5 * GIB).max(5 * GIB);
            app.smart.goal = Some(g);
            goal_fill(app, g);
        }
        KeyCode::Esc if app.smart.goal.is_some() => app.smart.goal = None,
        KeyCode::Char('d') => {
            let nodes: Vec<NodeId> = ms
                .iter()
                .filter(|m| app.smart.ticked.contains(&m.node) && app.demo.tree.is_within(m.node, app.cwd))
                .map(|m| m.node)
                .collect();
            if nodes.is_empty() {
                app.say("nothing ticked");
            } else {
                app.confirm_delete(nodes);
            }
        }
        KeyCode::Char('c') => {
            if let Some(Row::Item(i)) = rows.get(cur) {
                match &ms[*i].action {
                    CleanAction::Native(cmd) => app.say(format!("would run `{cmd}`, dry run first (demo)")),
                    _ => app.say("no tool command for this item; d deletes it"),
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
            format!(
                "≤ {} could be duplicates, from sizes alone · waiting for the scan to finish",
                text::size(d.upper_bound)
            ),
            Ink::new(th.warn, th.panel).bold(),
        ),
        DupeProgress::Hashing {
            candidates,
            bytes_total,
            bytes_read,
        } => (
            format!(
                "{}–{} in duplicates · {} candidates · {} of {} read · each file read once",
                text::size(d.range.0),
                text::size(d.range.1),
                text::count(candidates),
                text::size(bytes_read),
                text::size(bytes_total)
            ),
            Ink::new(th.text, th.panel).bold(),
        ),
        DupeProgress::Done { bytes_read } => (
            format!(
                "{} in duplicates · {} groups · read {} once",
                text::size(d.range.0),
                d.groups.len(),
                text::size(bytes_read)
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
            "lockstep hashing: groups split the moment copies differ",
            r.width.saturating_sub(36),
            Ink::new(th.faint, th.panel),
        );
    } else {
        ui::put(
            buf,
            r.x + 2,
            r.y + 1,
            "↵ open a group · ★ proposed original · R mark a reference folder · d replace copies with clones",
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
        let msg = match d.progress {
            DupeProgress::Done { .. } => "No duplicates below this folder.",
            _ => "Groups appear here as hashing confirms them.",
        };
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
                    if g.kind == DupeKind::Folder { "folder" } else { "file" },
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
                    "already clones, frees nothing".to_string()
                } else {
                    format!("{} each", text::size(g.size))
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
                    &format!("modified {}", text::age(days)),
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
            Some(DRow::Member(gi, mi)) => {
                let n = app.dupe_report.groups[*gi].members[*mi];
                if let Some(p) = app.demo.tree.parent(n) {
                    app.tab = Tab::Tree;
                    app.set_cwd(p, Some(n));
                }
            }
            None => {}
        },
        KeyCode::Char('R') => app.say("reference folders: phase 7"),
        KeyCode::Char('d') => app.say("replace copies with clones: phase 7 (demo shows the layout only)"),
        _ => {}
    }
}
