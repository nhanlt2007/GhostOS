//! Timeline UI and bounded previews for both local and MCP clients.
#[cfg(feature = "ui")]
use anyhow::Context;
use anyhow::{ensure, Result};
#[cfg(feature = "ui")]
use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind, KeyModifiers},
    execute, terminal,
};
use ghost_core::{internal_file, private_dir, Action, StepRecord};
use ghost_rewind::Snapshot;
#[cfg(feature = "ui")]
use ratatui::{
    backend::TestBackend,
    layout::{Constraint as C, Layout},
    style::{Color, Style, Stylize},
    text::Line,
    widgets::{Block, Paragraph, Wrap},
    Frame, Terminal,
};
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(feature = "ui")]
use {
    ghost_core::StateLedger,
    ghost_rewind::Workspace,
    std::io::{self, IsTerminal, Read},
};

const LIMIT: usize = 65536;
fn sample(root: &Path, path: &Path) -> Result<String> {
    let full = ghost_core::resolve(root, path)?;
    if !full.try_exists()? {
        return Ok(String::new());
    }
    let text = super::Target::bind(root, path, false)?.read()?;
    preview_text(text.as_bytes())
}
fn preview_text(bytes: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(bytes)?;
    ensure!(
        text.len() <= LIMIT && !text.contains('\0'),
        "large or binary file"
    );
    Ok(ghost_core::firewall::redact(text))
}
pub(crate) fn diff(root: &Path, s: &Snapshot, paths: &[PathBuf]) -> String {
    let mut result = String::new();
    for p in paths.iter().take(64) {
        if result.len() >= LIMIT {
            break;
        }
        let name = super::printable(&p.to_string_lossy()).replace(['\n', '\t'], "?");
        let saved = if let Some(bytes) = s.packed_bytes(p) {
            preview_text(bytes)
        } else {
            s.source_dir(p)
                .map_or_else(|| Ok(String::new()), |dir| sample(dir, p))
        };
        match (saved, sample(root, p)) {
            (Ok(old), Ok(new)) if old != new => {
                let diff = similar::TextDiff::configure()
                    .timeout(Duration::from_millis(30))
                    .diff_lines(&old, &new);
                result.push_str(
                    &diff
                        .unified_diff()
                        .context_radius(2)
                        .header(&format!("a/{name}"), &format!("b/{name}"))
                        .to_string(),
                );
            }
            _ => result.push_str(&format!("~ {name} [metadata or preview unavailable]\n")),
        }
    }
    if result.len() > LIMIT || paths.len() > 64 {
        let mut end = LIMIT.min(result.len());
        while !result.is_char_boundary(end) {
            end -= 1
        }
        result.truncate(end);
        result.push_str("\n[preview truncated]");
    }
    super::printable(&result)
}
fn location(root: &Path, id: u64) -> Result<PathBuf> {
    let mut d = root.to_owned();
    for part in [".ghostos".into(), "snapshots".into(), id.to_string()] {
        d.push(part);
        private_dir(&d, false)?;
    }
    Ok(d.join("preview.diff"))
}
pub(crate) fn save_diff(root: &Path, s: &Snapshot, paths: &[PathBuf]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let out = diff(root, s, paths);
    let file = location(root, s.id)?;
    let mut f = internal_file(&file, true)?;
    ensure!(f.metadata()?.len() == 0, "existing preview");
    f.write_all(out.as_bytes())?;
    Ok(())
}
#[cfg(feature = "ui")]
fn preview(root: &Path, r: &StepRecord) -> Result<String> {
    let path = location(root, r.snapshot_id)?;
    if path.try_exists()? {
        let mut buf = String::new();
        internal_file(&path, false)?
            .take(524288)
            .read_to_string(&mut buf)?;
        return Ok(super::printable(&buf));
    }
    if r.status == "checkpoint" {
        let w = Workspace::lock(root, false)?;
        let snap = w.inspect(r.snapshot_id)?;
        return Ok(diff(root, &snap, &snap.diff_files()?));
    }
    Ok(String::new())
}
#[cfg(feature = "ui")]
fn clock(ms: u128) -> String {
    let s = ms / 1000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        s / 3600 % 24,
        s / 60 % 60,
        s % 60,
        ms % 1000
    )
}
pub(crate) fn title(r: &StepRecord) -> String {
    match &r.action {
        Some(Action::RunShell { .. }) if r.status == "checkpoint" => "checkpoint".to_string(),
        Some(Action::RunShell { command }) => command.clone(),
        Some(Action::WriteFile { path, .. }) => format!("write {}", path.display()),
        Some(Action::ReadFile { path }) => format!("read {}", path.display()),
        Some(Action::DeleteFile { path }) => format!("delete {}", path.display()),
        Some(_) => "desktop".into(),
        None => format!("rewind → #{}", r.snapshot_id),
    }
}
#[cfg(feature = "ui")]
pub(crate) use display::run;
#[cfg(feature = "ui")]
mod display {
    use super::*;
    #[cfg(windows)]
    fn active(_: &Path) -> Option<u32> {
        None
    }
    #[cfg(unix)]
    fn active(root: &Path) -> Option<u32> {
        let dir = root.join(".ghostos");
        private_dir(&dir, false).ok()?;
        let mut text = String::new();
        internal_file(&dir.join("active.pid"), false)
            .ok()?
            .take(16)
            .read_to_string(&mut text)
            .ok()?;
        let pid = text.parse::<i32>().ok()?;
        (pid > 1 && unsafe { libc::getpgid(pid) } == pid).then_some(pid as u32)
    }
    const MINT: Color = Color::Rgb(92, 241, 196);
    const FAINT: Color = Color::Rgb(142, 167, 195);
    const RED: Color = Color::Rgb(255, 120, 124);
    const INK: Color = Color::Rgb(9, 16, 28);
    const BLUE: Color = Color::Rgb(125, 194, 255);
    #[derive(Default)]
    struct View {
        rows: Vec<StepRecord>,
        selected: usize,
        scroll: u16,
        patch: String,
        message: String,
        pid: Option<u32>,
    }
    impl View {
        fn refresh(&mut self, root: &Path, index: Option<usize>) -> Result<()> {
            let prior = self.rows.get(self.selected).map(|r| r.step_id);
            self.rows = StateLedger::new(root).read()?;
            self.pid = active(root);
            self.selected = index
                .unwrap_or(self.selected)
                .min(self.rows.len().saturating_sub(1));
            if prior != self.rows.get(self.selected).map(|r| r.step_id)
                && self
                    .rows
                    .get(self.selected)
                    .is_some_and(|r| r.action.is_some())
            {
                self.message.clear()
            }
            if self.message.is_empty()
                && self
                    .rows
                    .get(self.selected)
                    .is_some_and(|r| r.status == "rewound")
            {
                let r = &self.rows[self.selected];
                self.message = format!(
                    "Restored #{}   •   SHA-256 verified   •   {:.3} ms",
                    r.snapshot_id,
                    r.ms()
                );
            }
            self.patch = if let Some(r) = self.rows.get(self.selected) {
                preview(root, r).unwrap_or_else(|_| "Preview unavailable".into())
            } else {
                String::new()
            };
            Ok(())
        }
        fn rewind(&mut self, root: &Path, reviewed: Option<&str>) -> Result<()> {
            let id = self
                .rows
                .get(self.selected)
                .context("No checkpoint")?
                .snapshot_id;
            let start = std::time::Instant::now();
            let w = Workspace::lock(root, true)?;
            let latest = w.ledger().read()?;
            ensure!(
                latest.len() == self.rows.len()
                    && latest
                        .get(self.selected)
                        .is_some_and(|r| r.snapshot_id == id
                            && r.manifest_sha256 == self.rows[self.selected].manifest_sha256),
                "Timeline changed, reselect the step"
            );
            let r = match reviewed {
                Some(digest) => w.rewind_reviewed(id, digest)?,
                None => {
                    ensure!(
                        self.selected + 1 == latest.len(),
                        "select latest action or review first"
                    );
                    w.undo_latest()?
                }
            };
            let duration = start.elapsed().as_secs_f64() * 1000.;
            drop(w);
            self.message = format!(
                "Restored #{}  •  paths {}  •  SHA-256 verified  •  {:.3} ms",
                id,
                r.changed_files.len(),
                duration
            );
            self.scroll = 0;
            self.refresh(root, Some(usize::MAX))
        }
        fn draw(&self, f: &mut Frame) {
            let area = f.area();
            f.render_widget(Block::default().bg(INK), area);
            if area.width < 42 || area.height < 14 {
                f.render_widget(
                    Paragraph::new("GhostOS • enlarge to 42 × 14  /  q quit").fg(MINT),
                    area,
                );
                return;
            }
            let [header, body, foot] =
                Layout::vertical([C::Length(2), C::Min(8), C::Length(2)]).areas(area);
            let wide = area.width >= 96;
            let [left, mid, right] = if wide {
                Layout::horizontal([C::Percentage(31), C::Percentage(45), C::Percentage(24)])
                    .areas(body)
            } else {
                let [top, bottom] =
                    Layout::vertical([C::Percentage(46), C::Percentage(54)]).areas(body);
                let [a, b] = Layout::horizontal([C::Percentage(56), C::Percentage(44)]).areas(top);
                [a, bottom, b]
            };
            let top = Line::from(vec![
                "  >_  GhostOS   ".fg(MINT).bold(),
                "TIME TRAVEL     ".fg(FAINT),
                self.message.clone().fg(MINT),
            ]);
            f.render_widget(Paragraph::new(top), header);
            let block = |s: &'static str| {
                Block::bordered()
                    .border_style(Style::default().fg(Color::Rgb(56, 82, 111)))
                    .title(s.fg(BLUE).bold())
            };
            let mut lines = vec![];
            let cap = (left.height.saturating_sub(2) as usize / 3).max(1);
            let from = (self.selected + 1).saturating_sub(cap);
            for (i, r) in self.rows.iter().enumerate().skip(from).take(cap) {
                let branch = if i > 0 && self.rows[i - 1].action.is_none() && r.action.is_some() {
                    format!(" ← #{}", self.rows[i - 1].snapshot_id)
                } else {
                    String::new()
                };
                let marker = if r.action.is_none() {
                    "╰─↶"
                } else if i > 0 && self.rows[i - 1].action.is_none() {
                    "╭─◆"
                } else {
                    "├─●"
                };
                let c = if self.selected == i { MINT } else { FAINT };
                let snap = r
                    .timing
                    .as_ref()
                    .map(|t| {
                        if r.action.is_some() {
                            format!("{:.3} ms", t.checkpoint_ns as f64 / 1e6)
                        } else {
                            format!("{:.3} ms", r.ms())
                        }
                    })
                    .unwrap_or_else(|| "legacy".into());
                lines.push(
                    Line::from(format!(
                        " {marker} #{:02}   {}{branch}",
                        r.step_id,
                        clock(r.timestamp)
                    ))
                    .fg(c),
                );
                lines.push(
                    Line::from(format!(" │   {}", crate::printable(&title(r))))
                        .fg(if self.selected == i {
                            MINT
                        } else {
                            Color::White
                        })
                        .bold(),
                );
                lines.push(Line::from(format!(" │   {}  {}", r.status, snap)).fg(c));
            }
            f.render_widget(
                Paragraph::new(lines).block(block(" 01  Timeline · UTC ")),
                left,
            );
            let mut body = vec![];
            if self.rows.is_empty() {
                body.extend([
                    Line::from(" No checkpoints here yet.").fg(MINT),
                    Line::from(""),
                    Line::from(" Try a disposable project").fg(FAINT),
                    Line::from(" $ ghost demo --ui").fg(BLUE),
                    Line::from(""),
                    Line::from(" Or save this workspace").fg(FAINT),
                    Line::from(" $ ghost checkpoint").fg(BLUE),
                ]);
            } else if self.patch.is_empty() {
                body.push(Line::from(" No text changes").fg(FAINT))
            }
            for l in self.patch.lines().take(2048) {
                let col = match l.as_bytes().first() {
                    Some(b'+') => MINT,
                    Some(b'-') => RED,
                    Some(b'@') => BLUE,
                    _ => Color::White,
                };
                body.push(Line::from(format!(" {l}")).fg(col));
            }
            let restored = self
                .rows
                .get(self.selected)
                .is_some_and(|r| r.action.is_none());
            f.render_widget(
                Paragraph::new(body)
                    .block(block(if restored {
                        " 02  Original delta · undone "
                    } else {
                        " 02  Unified diff "
                    }))
                    .wrap(Wrap { trim: false })
                    .scroll((self.scroll, 0)),
                mid,
            );
            let mut info = vec![
                Line::from(" FIREWALL").fg(FAINT),
                Line::from(" Guarded · local").fg(MINT),
                Line::from(""),
                Line::from(" ACTIVE PTY").fg(FAINT),
                Line::from(format!(
                    " {}",
                    self.pid.map_or("idle".into(), |p| format!("PID {p}"))
                ))
                .fg(Color::White),
            ];
            if let Some(r) = self.rows.get(self.selected) {
                let t = r.timing.as_ref();
                info.extend([
                    Line::from(""),
                    Line::from(" STORAGE").fg(FAINT),
                    Line::from(format!(" {}", t.map_or("legacy", |x| &x.backend))).fg(BLUE),
                    Line::from(
                        t.and_then(|v| v.private_bytes)
                            .map_or(" private bytes n/a".into(), |n| {
                                format!(" {:.3} MB private", n as f64 / 1e6)
                            }),
                    )
                    .fg(Color::White),
                    Line::from(""),
                    Line::from(" STEP TOTAL").fg(FAINT),
                    Line::from(format!(" {:.3} ms", r.ms())).fg(MINT).bold(),
                    Line::from(format!(" changed paths  {}", r.changed_files.len()))
                        .fg(Color::White),
                ]);
            }
            f.render_widget(Paragraph::new(info).block(block(" 03  Inspector ")), right);
            f.render_widget(Paragraph::new(" ↑↓ select   Enter rewind   r review   q quit   PgUp/PgDn scroll\n Explicit rewind discards later edits.").fg(FAINT),foot);
        }
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = terminal::disable_raw_mode();
            let _ = execute!(
                io::stdout(),
                terminal::LeaveAlternateScreen,
                crossterm::cursor::Show
            );
        }
    }
    fn frame(view: &View, w: u16, h: u16, cells: bool) -> Result<()> {
        let mut term = Terminal::new(TestBackend::new(w, h))?;
        term.draw(|f| view.draw(f))?;
        let mut rows = vec![];
        for y in 0..h {
            let mut row = vec![];
            let mut text = String::new();
            for x in 0..w {
                let cell = &term.backend().buffer()[(x, y)];
                let col = match cell.fg {
                    Color::Rgb(r, g, b) => format!("{r:02x}{g:02x}{b:02x}"),
                    _ => "dde7fa".into(),
                };
                text.push_str(cell.symbol());
                row.push((cell.symbol(), col));
            }
            if !cells {
                println!("{text}")
            }
            rows.push(row)
        }
        if cells {
            println!("{}", serde_json::to_string(&rows)?)
        }
        Ok(())
    }
    pub(crate) fn run(root: &Path, once: bool, step: Option<u64>, cells: bool) -> Result<()> {
        let mut view = View::default();
        view.refresh(root, Some(usize::MAX))?;
        if let Some(s) = step {
            let i = view
                .rows
                .iter()
                .position(|r| r.step_id == s)
                .context("unknown step")?;
            view.refresh(root, Some(i))?;
        }
        if once || cells {
            return frame(&view, 116, 24, cells);
        }
        ensure!(
            io::stdin().is_terminal() && io::stdout().is_terminal(),
            "use --once without a terminal"
        );
        terminal::enable_raw_mode()?;
        let _guard = Guard;
        execute!(io::stdout(), terminal::EnterAlternateScreen)?;
        let mut term = Terminal::new(ratatui::backend::CrosstermBackend::new(io::stdout()))?;
        let mut pending: Option<String> = None;
        loop {
            term.draw(|f| view.draw(f))?;
            if crate::CANCEL.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            if !event::poll(Duration::from_millis(500))? {
                let follow = view.selected + 1 >= view.rows.len();
                if pending.is_none() {
                    view.refresh(root, follow.then_some(usize::MAX))?;
                }
                continue;
            }
            if let Event::Key(k) = event::read()? {
                if k.kind != KeyEventKind::Press {
                    continue;
                }
                if pending.is_some() && matches!(k.code, KeyCode::PageUp | KeyCode::PageDown) {
                    view.scroll = if k.code == KeyCode::PageUp {
                        view.scroll.saturating_sub(6)
                    } else {
                        view.scroll.saturating_add(6)
                    };
                    continue;
                }
                if pending.is_some() && k.code == KeyCode::Char('q') {
                    break;
                }
                if let Some(digest) = pending.take() {
                    if k.code == KeyCode::Char('y') {
                        if let Err(e) = view.rewind(root, Some(&digest)) {
                            view.message = crate::printable(&e.to_string())
                        }
                    } else {
                        view.message = "Cancelled".into()
                    }
                    continue;
                }
                let i = view.selected;
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => break,
                    KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => break,
                    KeyCode::Up | KeyCode::Char('k') => view.selected = i.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => view.selected = i + 1,
                    KeyCode::PageUp => view.scroll = view.scroll.saturating_sub(6),
                    KeyCode::PageDown => view.scroll = view.scroll.saturating_add(6),
                    KeyCode::Char('r') | KeyCode::Enter
                        if k.code == KeyCode::Char('r')
                            || i + 1 < view.rows.len()
                            || view.rows.get(i).is_some_and(|r| {
                                r.action.is_none()
                                    || r.timing
                                        .as_ref()
                                        .and_then(|t| t.after_sha256.as_ref())
                                        .is_none()
                            }) =>
                    {
                        let review = (|| -> Result<String> {
                            let row = view.rows.get(i).context("No checkpoint")?;
                            let w = Workspace::lock(root, false)?;
                            let snap = w.inspect(row.snapshot_id)?;
                            let (paths, revision) = snap.delta()?;
                            view.patch = diff(root, &snap, &paths);
                            view.scroll = 0;
                            view.message = format!(
                                "Restore #{}? Discard later edits   [y] yes   [Esc] cancel",
                                snap.id
                            );
                            Ok(revision)
                        })();
                        match review {
                            Ok(rev) => pending = Some(rev),
                            Err(e) => view.message = crate::printable(&e.to_string()),
                        }
                    }
                    KeyCode::Enter => {
                        if let Err(e) = view.rewind(root, None) {
                            view.message = crate::printable(&e.to_string())
                        }
                    }
                    _ => {}
                }
                if i != view.selected {
                    view.scroll = 0;
                    view.refresh(root, None)?
                }
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn responsive() -> Result<()> {
            for (width, height) in [(35, 8), (72, 24), (140, 30)] {
                let mut t = Terminal::new(TestBackend::new(width, height))?;
                t.draw(|f| View::default().draw(f))?;
            }
            Ok(())
        }
    }
}
