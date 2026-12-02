mod data;
mod feed;
mod ioc;
mod prefs;
mod terminal;

use std::{
    io::{IsTerminal, stdout},
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use bpm_views::views::dring::tune::{Planes, recent::View as RecentView};
use bpm_views::{DeliveryRingScreen, RecentReplay, StartPage};
use clap::Parser;
use pv_registry::Registry;
use ratatui::{Terminal, backend::TestBackend};
use serde_json::Value;
use tracing_subscriber::EnvFilter;
use tui_core::{App, ScreenLike};

use data::{MAX_SHOTS, TurnRange};
use ioc::{Ioc, RecentQuery, Replay, Waveforms};
use prefs::{PlaneChoice, Preferences, Screen, View, preferences_path};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Direct Delivery Ring IOC name server
    #[arg(long, default_value = "10.200.12.21:5075", value_name = "HOST:PORT")]
    ioc: String,

    /// Refuse IOC setting writes for this session.
    #[arg(long)]
    read_only: bool,

    /// Open the original Recent injections view at turns 2–1,000.
    #[arg(long, conflicts_with = "range")]
    tune_1000: bool,

    /// Open a local history export with the original Recent injections view.
    #[arg(long, conflicts_with_all = ["once", "screen", "snapshot", "range", "depth"])]
    recent_replay: Option<PathBuf>,

    /// tbt-processor executable used by local replay.
    #[arg(long, default_value = "tbt-processor")]
    processor: PathBuf,

    /// Open this screen on startup.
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
    let saved_preferences = path.as_deref().is_some_and(|p| p.is_file());
    let mut prefs = match Preferences::load(path.as_deref()) {
        Ok(prefs) => prefs,
        Err(error) => {
            eprintln!("{error:#}. Using display defaults.");
            Preferences::default()
        }
    };
    if let Some(screen) = cli.screen {
        prefs.screen = screen;
    }
    if cli.tune_1000 {
        prefs.range = TurnRange::parse("2-1000")?;
    } else if let Some(range) = &cli.range {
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
        println!(
            "{}",
            serde_json::to_string_pretty(&once(&cli, &ioc, &prefs)?)?
        );
        return Ok(());
    }
    configure(&cli)?;

    if cli.read_only || cli.recent_replay.is_some() || cli.snapshot.is_some() {
        epics_client::read_only::set(true);
    }
    bpm_views::set_version(env!("CARGO_PKG_VERSION"));
    let start = start_page(&cli, &prefs, saved_preferences);
    if cli.snapshot.is_none() && !stdout().is_terminal() {
        bail!("Open tune-tui in a terminal, or use --once to read from the IOC");
    }
    let errors = cli
        .snapshot
        .is_none()
        .then(tui_core::stderr_capture::install);
    if errors.is_some() {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
            .with_writer(std::io::stderr)
            .try_init();
    }

    let registry = Registry::spawn();
    let screen: Box<dyn ScreenLike> = if let Some(directory) = cli.recent_replay {
        Box::new(
            RecentReplay::open(directory, cli.processor, cli.tune_1000)
                .map_err(anyhow::Error::msg)?
                .with_vertical_minimum(prefs.vertical_minimum),
        )
    } else {
        let mut screen =
            DeliveryRingScreen::new(&registry, start).with_vertical_minimum(prefs.vertical_minimum);
        if saved_preferences && !cli.tune_1000 {
            screen.restore_plot_preferences(
                match prefs.view {
                    View::ByShot => RecentView::ByShot,
                    View::Tune => RecentView::Trajectory,
                    View::Orbit => RecentView::Orbit,
                },
                match prefs.planes {
                    PlaneChoice::H => Planes::X,
                    PlaneChoice::V => Planes::Y,
                    PlaneChoice::Both => Planes::Both,
                },
            );
        }
        screen = screen.with_save_defaults(move |page, view, planes, vertical_minimum| {
            save_display_preferences(
                path.as_deref(),
                &prefs,
                page,
                view,
                planes,
                vertical_minimum,
            )
            .map_err(|error| error.to_string())
        });
        if cli.snapshot.is_some() {
            let end = Instant::now() + Duration::from_secs(7);
            loop {
                screen.tick(&registry);
                if screen.ready() || Instant::now() >= end {
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
        }
        Box::new(screen)
    };
    let mut app = App::new(screen, registry, Box::new(|_, _| None));
    app.errors = errors;
    match cli.snapshot {
        Some(size) => render_snapshot(&mut app, &size),
        None => terminal::open(&mut app),
    }
}

fn configure(cli: &Cli) -> Result<()> {
    let graphics = std::env::var("TUNE_TUI_GRAPHICS").ok();
    if let Some(mode) = graphics.as_deref() {
        ensure!(
            matches!(mode, "kitty" | "text" | "old"),
            "TUNE_TUI_GRAPHICS must be kitty, text, or old"
        );
    }
    // The native registry and terminal probe read these at startup. This
    // function runs before the registry, logger, or terminal threads exist.
    unsafe {
        std::env::set_var("EPICS_PVA_NAME_SERVERS", &cli.ioc);
        std::env::set_var("EPICS_PVA_ADDR_LIST", "");
        std::env::set_var("EPICS_PVA_AUTO_ADDR_LIST", "NO");
        if let Some(mode) = graphics {
            std::env::set_var("PLOT_TUI_GRAPHICS", mode);
        }
    }
    Ok(())
}

fn start_page(cli: &Cli, prefs: &Preferences, saved_preferences: bool) -> StartPage {
    let screen = cli.screen.or_else(|| {
        if cli.tune_1000 || cli.range.is_some() || cli.depth.is_some() {
            Some(Screen::Live)
        } else {
            saved_preferences.then_some(prefs.screen)
        }
    });
    match screen {
        None | Some(Screen::Orbit) => StartPage::Overview,
        Some(Screen::Live) => StartPage::Recent {
            range: Some((prefs.range.start, prefs.range.end)),
            depth: Some(prefs.depth),
        },
        Some(Screen::Tune) => StartPage::Tune,
        Some(Screen::Saved) => StartPage::Saved,
        Some(Screen::Spec) => StartPage::Settings,
    }
}

fn save_display_preferences(
    path: Option<&std::path::Path>,
    defaults: &Preferences,
    page: StartPage,
    view: RecentView,
    planes: Planes,
    vertical_minimum: usize,
) -> Result<()> {
    let mut prefs = defaults.clone();
    prefs.screen = match page {
        StartPage::Overview => Screen::Orbit,
        StartPage::Tune => Screen::Tune,
        StartPage::Recent { range, depth } => {
            if let Some((start, end)) = range {
                prefs.range = TurnRange { start, end };
            }
            if let Some(depth) = depth {
                prefs.depth = depth;
            }
            Screen::Live
        }
        StartPage::Saved => Screen::Saved,
        StartPage::Settings => Screen::Spec,
    };
    prefs.view = match view {
        RecentView::ByShot => View::ByShot,
        RecentView::Trajectory => View::Tune,
        RecentView::Orbit => View::Orbit,
    };
    prefs.planes = match planes {
        Planes::X => PlaneChoice::H,
        Planes::Y => PlaneChoice::V,
        Planes::Both => PlaneChoice::Both,
    };
    prefs.vertical_minimum = vertical_minimum;
    prefs.save(path)
}

fn render_snapshot(app: &mut App, size: &str) -> Result<()> {
    let (cols, rows) = size
        .split_once('x')
        .context("Use COLSxROWS for --snapshot")?;
    let (width, height) = (cols.parse::<u16>()?, rows.parse::<u16>()?);
    ensure!(
        (40..=400).contains(&width) && (12..=140).contains(&height),
        "Snapshot size must be between 40x12 and 400x140"
    );
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    tui_gfx::begin_frame();
    app.render(&mut terminal)?;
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
        Screen::Tune => ioc.tune_result(),
        Screen::Orbit => Ok(serde_json::to_value(ioc.orbit()?)?),
        Screen::Spec => ioc.spec(),
    }
}
