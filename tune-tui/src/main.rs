mod app;
mod data;
mod ioc;
mod prefs;
mod ui;

use std::{
    io::{IsTerminal, stdout},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Result, bail, ensure};
use clap::Parser;
use crossterm::event::{self, Event, KeyEventKind};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::Value;

use app::App;
use data::{MAX_SHOTS, TurnRange};
use ioc::{Ioc, RecentQuery, Replay, Waveforms};
use prefs::{Preferences, Screen, preferences_path};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Direct Delivery Ring IOC name server
    #[arg(long, default_value = "10.200.12.21:5075", value_name = "HOST:PORT")]
    ioc: String,

    /// Open this screen on startup
    #[arg(long)]
    screen: Option<Screen>,

    /// Stored turn or inclusive stored turn range
    #[arg(long, value_name = "START-END")]
    range: Option<String>,

    /// Recent injection count, from 1 through 200
    #[arg(long)]
    depth: Option<usize>,

    /// Use this beam threshold for a private saved-shot refit
    #[arg(long, value_name = "COUNTS")]
    refit_threshold: Option<f64>,

    /// Print one IOC read in JSON without opening the terminal screen
    #[arg(long)]
    once: bool,

    /// Print a terminal snapshot for one IOC read
    #[arg(long, conflicts_with = "once", value_name = "COLSxROWS")]
    snapshot: Option<String>,

    /// Saved capture ID to fetch with --once
    #[arg(long, requires_all = ["once", "generation"], value_name = "ID")]
    capture: Option<String>,

    /// Saved capture generation
    #[arg(long, requires = "capture")]
    generation: Option<u64>,

    /// Refit the saved capture before printing the response
    #[arg(long, requires = "capture")]
    refit: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Some(threshold) = cli.refit_threshold {
        ensure!(
            threshold.is_finite() && threshold >= 0.0,
            "Beam threshold must be finite and nonnegative"
        );
    }
    let path = preferences_path();
    let (mut prefs, notice) = match Preferences::load(path.as_deref()) {
        Ok(prefs) => (prefs, None),
        Err(error) => (
            Preferences::default(),
            Some(format!("{error:#}. Using display defaults.")),
        ),
    };
    if let Some(screen) = cli.screen {
        prefs.screen = screen;
    }
    if let Some(range) = &cli.range {
        prefs.range = TurnRange::parse(range)?;
    }
    if let Some(depth) = cli.depth {
        ensure!(
            (1..=MAX_SHOTS).contains(&depth),
            "Depth must be in 1–{MAX_SHOTS}"
        );
        prefs.depth = depth;
    }
    let ioc = Ioc::new(cli.ioc.clone())?;
    if cli.once {
        let value = once(&cli, &ioc, &prefs)?;
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    let app = App::new(ioc, cli.ioc, prefs, path, cli.refit_threshold, notice)?;
    if let Some(size) = cli.snapshot {
        render_snapshot(app, &size)
    } else {
        run_terminal(app)
    }
}

fn once(cli: &Cli, ioc: &Ioc, prefs: &Preferences) -> Result<Value> {
    if let (Some(id), Some(generation)) = (&cli.capture, cli.generation) {
        let saved = ioc.capture_raw(id, generation, prefs.range)?;
        if !cli.refit {
            return Ok(saved);
        }
        ensure!(
            Waveforms::from_metadata(&saved["meta"]).available(),
            "This saved result has no retained waveforms. Refit is unavailable."
        );
        let spec = cli
            .refit_threshold
            .map(|threshold| -> Result<_> {
                let result = &saved["result"];
                let capture = result.get("capture").unwrap_or(result);
                ioc::private_threshold(&capture["effective_spec"], threshold)
            })
            .transpose()?;
        let mut replay = ioc.start_refit(id, generation, prefs.range, spec)?;
        let then = Instant::now() + Duration::from_secs(120);
        loop {
            match replay {
                Replay::Done(raw) => return Ok(raw),
                Replay::Pending(token) => {
                    ensure!(
                        Instant::now() < then,
                        "Refit did not finish within two minutes"
                    );
                    thread::sleep(Duration::from_millis(600));
                    replay = ioc.poll_refit(&token)?;
                }
            }
        }
    }
    match prefs.screen {
        Screen::Live => ioc
            .recent_raw(
                RecentQuery {
                    range: prefs.range,
                    depth: prefs.depth,
                },
                None,
            )?
            .ok_or_else(|| anyhow::anyhow!("IOC returned no initial recent history")),
        Screen::Saved => ioc.saved_raw(None),
        Screen::Orbit => Ok(serde_json::to_value(ioc.orbit()?)?),
        Screen::Spec => ioc.spec(),
    }
}

fn render_snapshot(mut app: App, size: &str) -> Result<()> {
    let (width, height) = size
        .split_once('x')
        .ok_or_else(|| anyhow::anyhow!("Use COLSxROWS"))?;
    let (width, height) = (width.parse::<u16>()?, height.parse::<u16>()?);
    ensure!(
        (40..=240).contains(&width) && (12..=100).contains(&height),
        "Snapshot bounds are 40–240 columns by 12–100 rows"
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        app.tick(Instant::now())?;
        let ready = match app.prefs.screen {
            Screen::Live => app.live.is_some(),
            Screen::Saved => {
                app.capture.is_some()
                    || app
                        .saved
                        .as_ref()
                        .is_some_and(|page| page.entries.is_empty())
            }
            Screen::Orbit => app.current_orbit.is_some(),
            Screen::Spec => app.spec.is_some(),
        };
        if ready || app.error.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    terminal.draw(|frame| ui::draw(frame, &app))?;
    let buffer = terminal.backend().buffer();
    for y in 0..height {
        let mut row = String::new();
        for x in 0..width {
            row.push_str(buffer[(x, y)].symbol());
        }
        println!("{}", row.trim_end());
    }
    Ok(())
}

fn run_terminal(mut app: App) -> Result<()> {
    if !stdout().is_terminal() {
        bail!("Open tune-tui in a terminal, or use --once to read from the IOC");
    }
    let mut terminal = ratatui::try_init()?;
    let run = (|| -> Result<()> {
        let mut redraw = true;
        loop {
            redraw |= app.tick(Instant::now())?;
            if redraw {
                terminal.draw(|frame| ui::draw(frame, &app))?;
                redraw = false;
            }
            if event::poll(Duration::from_millis(60))? {
                match event::read()? {
                    Event::Key(key)
                        if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) =>
                    {
                        if !app.key(key) {
                            break;
                        }
                        redraw = true;
                    }
                    Event::Resize(..) => redraw = true,
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    let restore = ratatui::try_restore();
    run?;
    restore?;
    Ok(())
}
