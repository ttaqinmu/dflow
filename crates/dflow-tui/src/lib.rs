mod layout;
mod render;
mod state;
mod watch;

use crossterm::event::{self, Event};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use dflow_core::comparison::Comparison;
use dflow_core::git::{self, CaptureResult, CapturedSnapshot};
use dflow_core::report::AnalysisSession;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;
use std::io::{self, Stdout};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct TerminalGuard {
    raw: bool,
    alternate: bool,
}

impl TerminalGuard {
    fn enter() -> io::Result<Self> {
        let mut guard = Self {
            raw: false,
            alternate: false,
        };
        enable_raw_mode()?;
        guard.raw = true;
        execute!(io::stdout(), EnterAlternateScreen)?;
        guard.alternate = true;
        Ok(guard)
    }

    fn restore(&mut self) -> io::Result<()> {
        let mut failure = None;
        if self.alternate {
            if let Err(error) = execute!(io::stdout(), LeaveAlternateScreen) {
                failure = Some(error);
            }
            self.alternate = false;
        }
        if self.raw {
            if let Err(error) = disable_raw_mode() {
                failure.get_or_insert(error);
            }
            self.raw = false;
        }
        failure.map_or(Ok(()), Err)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

fn same_snapshot(a: &CapturedSnapshot, b: &CapturedSnapshot) -> bool {
    a.kind == b.kind
        && a.content_id == b.content_id
        && a.commit_id == b.commit_id
        && a.branch == b.branch
}

fn same_capture(a: &CaptureResult, b: &CaptureResult) -> bool {
    same_snapshot(&a.pair.base, &b.pair.base)
        && same_snapshot(&a.pair.target, &b.pair.target)
        && a.diagnostics == b.diagnostics
}

pub fn run(
    session: AnalysisSession,
    mode: &Comparison,
    depth: usize,
    discovery_dir: PathBuf,
) -> io::Result<bool> {
    let mut app = state::App::new(session, mode, depth);
    let mut watch = watch::ReloadWatch::new(mode, &discovery_dir);
    let guard = Arc::new(Mutex::new(TerminalGuard::enter()?));
    let previous = Arc::new(std::panic::take_hook());
    let panic_guard = Arc::clone(&guard);
    let panic_previous = Arc::clone(&previous);

    std::panic::set_hook(Box::new(move |info| {
        if let Ok(mut guard) = panic_guard.lock() {
            let _ = guard.restore();
        }
        panic_previous(info);
    }));

    let result = (|| {
        // Debug-only terminal lifecycle probes for the pseudoterminal validation harness.
        #[cfg(debug_assertions)]
        match std::env::var("DFLOW_INTERNAL_TUI_FAULT").as_deref() {
            Ok("panic") => panic!("injected terminal panic"),
            Ok("error") => return Err(io::Error::other("injected terminal error")),
            _ => {}
        }

        let mut terminal = Terminal::new(CrosstermBackend::<Stdout>::new(io::stdout()))?;
        let mut redraw = true;

        loop {
            if redraw {
                let size = terminal.size()?;
                let viewport = Rect::new(
                    0,
                    0,
                    size.width.saturating_sub(2),
                    size.height.saturating_sub(render::HEADER_HEIGHT + 2),
                );
                app.clamp(viewport);
                terminal.draw(|frame| render::render(&app, frame))?;
                redraw = false;
            }

            if matches!(mode, Comparison::Branch { .. }) {
                match event::read()? {
                    Event::Key(key) if app.handle_key(key) => break,
                    Event::Key(_) | Event::Resize(_, _) => redraw = true,
                    _ => {}
                }
                continue;
            }

            if event::poll(Duration::from_millis(50))? {
                loop {
                    match event::read()? {
                        Event::Key(key) if app.handle_key(key) => {
                            return Ok(app.session.complete() && app.reload_error.is_none());
                        }
                        Event::Key(_) | Event::Resize(_, _) => redraw = true,
                        _ => {}
                    }
                    if !event::poll(Duration::ZERO)? {
                        break;
                    }
                }
            }

            if watch.should_capture(Instant::now()) {
                match git::capture_comparison(mode, discovery_dir.clone()) {
                    Ok(capture) => {
                        if !same_capture(&capture, &app.session.capture) {
                            app.replace_session(AnalysisSession::new(capture));
                            redraw = true;
                        } else if app.reload_error.take().is_some() {
                            redraw = true;
                        }
                    }
                    Err(error) => {
                        let message = error.to_string();
                        if app.reload_error.as_ref() != Some(&message) {
                            app.reload_error = Some(message);
                            redraw = true;
                        }
                    }
                }
                watch.captured(Instant::now());
            }
        }
        Ok(app.session.complete() && app.reload_error.is_none())
    })();

    let cleanup = guard
        .lock()
        .map_err(|_| io::Error::other("terminal cleanup state poisoned"))
        .and_then(|mut guard| guard.restore());

    std::panic::set_hook(Box::new(move |info| previous(info)));
    cleanup.and(result)
}
