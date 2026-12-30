//! `rextile-term`: one Rex terminal block in a window of its own. All windows are one process's.

mod bar;
mod binding;
mod block;
mod brush;
mod copied;
mod drag;
mod font;
mod grab;
mod keys;
mod leader;
mod link;
mod local;
mod mount;
mod picture;
mod session;
mod share;
mod theme;
mod view;

use std::{cell::Cell, ffi::OsString, path::PathBuf, rc::Rc};

use anyhow::{Context, Result};
use clap::Parser;
use gpui::{
    App, AppContext, AsyncApp, Bounds, Point, WindowBounds, WindowDecorations, WindowOptions, px,
};
use gpui_platform::application;
use rex_client::{Server, control::Block};
use rextile_vt::theme::Theme;
use rextile_wm::model::block_class;
use serde::{Deserialize, Serialize};
use tokio::runtime::{Handle, Runtime};

use font::Metrics;
use link::Ends;
use share::Turn;
use theme::Source;
use view::View;

/// Until the window has its size.
const FIRST_SIZE: link::Cells = (80, 24);

/// Where data is shared by default.
const SHARED: &str = "/usr/local/share:/usr/share";

/// Rextile gives the programs it runs these as variables.
#[derive(Parser, Serialize, Deserialize)]
struct Args {
    /// Where Rex listens; several are tried in order.
    #[arg(
        long = "endpoint",
        env = "REX_SERVER",
        required_unless_present_any = ["program", "replace"]
    )]
    endpoints: Vec<String>,
    /// The window's app ID; by default the one rextile places it by.
    #[arg(long, env = "REXTILE_CLASS")]
    class: Option<String>,
    /// By default the system's monospace font.
    #[arg(long)]
    font: Option<String>,
    #[arg(long, default_value_t = 14.)]
    font_size: f32,
    /// A Ghostty theme, as its `theme` setting takes it; by default the colors of Ghostty's config.
    #[arg(long)]
    theme: Option<String>,
    /// A folder of themes, before the ones installed with Ghostty.
    #[arg(long)]
    themes: Option<PathBuf>,
    /// How many cells wide to open; by default the desktop decides.
    #[arg(long, requires = "rows")]
    columns: Option<u16>,
    #[arg(long, requires = "columns")]
    rows: Option<u16>,
    #[arg(env = "REX_SESSION", required_unless_present_any = ["program", "replace"])]
    session: Option<String>,
    #[arg(env = "REX_BLOCK", required_unless_present_any = ["program", "replace"])]
    block: Option<String>,
    /// Open no window, but end the processes of other builds, whose panes rextile then opens again.
    #[arg(long, conflicts_with = "program")]
    replace: bool,
    /// A program of this machine to run in place of a block.
    #[arg(last = true, requires = "class")]
    program: Vec<String>,
}

fn main() -> Result<()> {
    let args = Args::parse();
    if args.replace {
        return share::replace(&share::socket()?);
    }
    let listener = match share::enter(&share::socket()?, &args, share::PATIENCE)? {
        Turn::Done => return Ok(()),
        Turn::First(listener) => Some(listener),
        Turn::Alone => None,
    };

    let runtime = runtime()?;
    let mut others = {
        let _entered = runtime.enter();
        listener.map(share::listen::<Args>).transpose()?
    };
    let tokio = runtime.handle().clone();
    application().run(move |cx: &mut App| {
        // gpui quits once the last window closes, even while another opens.
        let quitting = Rc::new(Cell::new(false));
        let quits = quitting.clone();
        cx.on_window_closed(move |cx, _| quits.set(cx.windows().is_empty()))
            .detach();

        cx.spawn(async move |cx| {
            if let Err(err) = open(args, &tokio, cx).await {
                eprintln!("rextile-term: {err:#}");
                cx.update(|cx| cx.quit());
                return;
            }
            let Some(others) = &mut others else {
                return;
            };
            while let Some(asked) = others.recv().await {
                let Some((window, asker)) = asked.take().await else {
                    continue;
                };
                let opened = open(window, &tokio, cx).await;
                if quitting.get() {
                    return;
                }
                asker.answer(opened.map_err(|err| format!("{err:#}"))).await;
            }
        })
        .detach();
    });
    Ok(())
}

fn runtime() -> Result<Runtime> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()?;
    Ok(runtime)
}

/// What the window shows. Needs a Tokio runtime.
fn source(args: Args, size: link::Cells, theme: Theme) -> Result<Ends> {
    if !args.program.is_empty() {
        return local::run(&args.program, size, theme);
    }
    let server = Server::any(args.endpoints.iter().map(String::as_str));
    let block = Block {
        session: args.session.context("which session?")?,
        id: args.block.context("which block?")?,
    };
    Ok(link::follow(server, block, size, theme))
}

/// Where a window's colors come from.
fn colors(args: &Args) -> Result<Source> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let home = home.context("HOME is not set")?;
    let folder = |name: &str, usual: &str| {
        let set = std::env::var_os(name).filter(|set| !set.is_empty());
        set.map_or_else(|| home.join(usual), PathBuf::from)
    };
    let shared = std::env::var_os("XDG_DATA_DIRS").unwrap_or_else(|| SHARED.into());
    let installed = std::iter::once(folder("XDG_DATA_HOME", ".local/share"))
        .chain(std::env::split_paths::<OsString>(&shared))
        .map(|data| data.join("ghostty/themes"));
    Ok(Source {
        theme: args.theme.clone(),
        config: folder("XDG_CONFIG_HOME", ".config").join("ghostty"),
        themes: args.themes.iter().cloned().chain(installed).collect(),
    })
}

async fn open(args: Args, tokio: &Handle, cx: &AsyncApp) -> Result<()> {
    let font_size = px(args.font_size);
    let family = font::family(args.font.clone());
    let cells = args.columns.zip(args.rows);
    let bounds = cells
        .map(|cells| {
            let text = cx.update(|cx| cx.text_system().clone());
            let metrics = Metrics::new(family.clone(), font_size, 1., &text)?;
            let size = view::room(cells, &metrics);
            Ok::<_, anyhow::Error>(WindowBounds::Windowed(Bounds::new(Point::default(), size)))
        })
        .transpose()?;
    let colors = colors(&args)?;
    let theme = colors.theme(view::scheme(cx.update(|cx| cx.window_appearance())));
    let class = args.class.clone();
    let options = WindowOptions {
        app_id: class.or_else(|| args.block.as_deref().map(block_class)),
        window_bounds: bounds,
        window_decorations: Some(WindowDecorations::Server),
        ..WindowOptions::default()
    };
    let ends = {
        let _entered = tokio.enter();
        source(args, cells.unwrap_or(FIRST_SIZE), theme)?
    };

    let opened = cx.open_window(options, move |window, cx| {
        cx.new(|cx| {
            let mut view =
                View::new(ends, colors, (family, font_size), window, cx).expect("a key encoder");
            view.listen(window, cx);
            view
        })
    });
    opened.await.context("opening a window")?;
    Ok(())
}
