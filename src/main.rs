//! venus: a terminal client for MPD in tabs, with cover art, metadata
//! and everything the MPD with Tidal and Qobuz offers.

mod app;
mod charts;
mod gfx;
mod iterm;
mod lyrics;
mod meta;
mod meter_art;
mod meters;
mod stats;
mod model;
mod mpd;
mod streaming;
mod ui;
mod vu;
mod worker;

use std::time::Duration;

use anyhow::{Result, bail};
use crossterm::event::EventStream;
use futures::StreamExt;
use ratatui_image::picker::cap_parser::QueryStdioOptions;
use ratatui_image::picker::{Picker, ProtocolType};
use tokio::sync::mpsc::unbounded_channel;

use app::App;
use mpd::Target;

/// How many things are loaded from MPD at the same time.
const WORKERS: usize = 2;

const USAGE: &str = "\
venus: a terminal client for MPD in tabs, with cover art

Usage: venus [OPTIONS] [[PASSWORD@]HOST[:PORT] | SOCKET]

Without an address, MPD_HOST and MPD_PORT are used, then localhost:6600.

Options:
  -p, --protocol NAME   draw covers with: kitty, sixel, iterm2, blocks
                        (the default is what the terminal supports)
      --vu SOURCE       where the VU meter gets its levels: fifo, the path
                        of a pipe, the HOST[:PORT] of mpdvu, or off
                        (the default: /tmp/mpd.fifo if MPD is on this
                        machine, else mpdvu on the machine of MPD)
  -h, --help            show this help
  -V, --version         show the version
      --meter NAME      the meter to start with: needles, crossed, history,
                        spectrum, mirror, curve, scope, vu, or off
      --dots            draw the meters with dots also where the terminal
                        shows images (kitty, sixel, iterm2)

The environment variables VENUS_PROTOCOL, VENUS_VU and VENUS_METER set the
defaults of --protocol, --vu and --meter; VENUS_DOTS=1 is --dots.
VENUS_LANG (e.g. es) is the language of the biographies; the default is
the language of the system.

Press ? inside the program for the keys.";

struct Args {
    address: Option<String>,
    protocol: Option<ProtocolType>,
    vu: Option<String>,
    /// `None` inside: no meter to start with.
    meter: Option<Option<vu::Kind>>,
    /// Draw the meters with dots, whatever the terminal can do.
    dots: bool,
}

/// What to ask the terminal, besides whether it shows images: the
/// meters send a picture many times a second, which costs little
/// through shared memory, where the terminal is on this machine, and
/// little enough compressed, where it is not: they are flat colours.
/// Sixel needs to know the background, for it has no translucent
/// pixels.
fn query_options() -> QueryStdioOptions {
    QueryStdioOptions {
        terminal_background_color_osc: true,
        kitty_compression: true,
        #[cfg(not(windows))]
        kitty_shared_memory_object: QueryStdioOptions::probe_kitty_smo(),
        ..Default::default()
    }
}

fn parse_meter(name: &str) -> Result<Option<vu::Kind>> {
    match name {
        "off" | "none" => Ok(None),
        _ => match vu::Kind::parse(name) {
            Some(kind) => Ok(Some(kind)),
            None => bail!("unknown meter '{name}' (needles, crossed, history, spectrum, mirror, curve, scope, vu, off)"),
        },
    }
}

fn parse_protocol(name: &str) -> Result<ProtocolType> {
    Ok(match name.to_lowercase().as_str() {
        "kitty" => ProtocolType::Kitty,
        "sixel" => ProtocolType::Sixel,
        "iterm2" | "iterm" => ProtocolType::Iterm2,
        "blocks" | "halfblocks" => ProtocolType::Halfblocks,
        _ => bail!("unknown protocol “{name}”; use kitty, sixel, iterm2 or blocks"),
    })
}

fn parse_args() -> Result<Option<Args>> {
    let mut args = Args { address: None, protocol: None, vu: None, meter: None, dots: false };
    args.dots = std::env::var("VENUS_DOTS").is_ok_and(|v| !v.is_empty() && v != "0");
    if let Ok(name) = std::env::var("VENUS_PROTOCOL") {
        if !name.is_empty() {
            args.protocol = Some(parse_protocol(&name)?);
        }
    }

    args.vu = std::env::var("VENUS_VU").ok().filter(|s| !s.is_empty());
    if let Some(name) = std::env::var("VENUS_METER").ok().filter(|s| !s.is_empty()) {
        args.meter = Some(parse_meter(&name)?);
    }

    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("venus {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "-p" | "--protocol" => {
                let Some(name) = it.next() else {
                    bail!("{arg} needs a name");
                };
                args.protocol = Some(parse_protocol(&name)?);
            }
            "--dots" => args.dots = true,
            "--vu" => {
                let Some(source) = it.next() else {
                    bail!("{arg} needs a source");
                };
                args.vu = Some(source);
            }
            _ if arg.starts_with("--vu=") => args.vu = Some(arg["--vu=".len()..].to_owned()),
            "--meter" => {
                let Some(name) = it.next() else {
                    bail!("{arg} needs the name of a meter");
                };
                args.meter = Some(parse_meter(&name)?);
            }
            _ if arg.starts_with("--meter=") => args.meter = Some(parse_meter(&arg["--meter=".len()..])?),
            _ if arg.starts_with("--protocol=") => {
                args.protocol = Some(parse_protocol(&arg["--protocol=".len()..])?);
            }
            _ if arg.starts_with('-') => bail!("unknown option {arg}; try --help"),
            _ if args.address.is_some() => bail!("only one address, please"),
            _ => args.address = Some(arg),
        }
    }
    Ok(Some(args))
}

fn main() -> Result<()> {
    let Some(args) = parse_args()? else {
        return Ok(());
    };

    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let result = runtime.block_on(run(args));
    // do not wait for a connection which hangs
    runtime.shutdown_background();
    result
}

async fn run(args: Args) -> Result<()> {
    let target = Target::parse(args.address.as_deref());

    let mut terminal = ratatui::init();

    // this asks the terminal what it can do, which must happen before
    // anything else reads the keyboard
    let mut picker = Picker::from_query_stdio_with_options(query_options()).unwrap_or_else(|_| Picker::halfblocks());
    if let Some(protocol) = args.protocol {
        picker.set_protocol_type(protocol);
    }

    let (events_tx, mut events) = unbounded_channel();
    let (ctl_tx, ctl_rx) = unbounded_channel();
    let mut jobs = Vec::new();
    for id in 0..WORKERS {
        let (tx, rx) = unbounded_channel();
        jobs.push(tx);
        tokio::spawn(worker::browse(id, target.clone(), rx, events_tx.clone()));
    }
    tokio::spawn(worker::control(target.clone(), ctl_rx, events_tx.clone()));
    tokio::spawn(worker::idle(target.clone(), events_tx.clone()));

    let meter = match &args.vu {
        Some(spec) => vu::Source::parse(spec),
        None => vu::Source::auto(&target),
    }
    .map(vu::Meter::new);

    let mut app = App::new(target.label(), picker, meter, jobs, ctl_tx, events_tx);
    app.art.on = !args.dots;
    match args.meter {
        Some(Some(kind)) => {
            if let Some(meter) = app.meter.as_mut() {
                meter.set_kind(kind);
            }
        }
        Some(None) => app.show_vu = false,
        None => {}
    }
    let mut keys = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(50));

    let result = loop {
        if app.dirty {
            app.dirty = false;
            if let Err(e) = terminal.draw(|f| ui::draw(f, &mut app)) {
                break Err(e.into());
            }
        }

        tokio::select! {
            key = keys.next() => match key {
                Some(Ok(event)) => app.on_term(event),
                Some(Err(e)) => break Err(e.into()),
                None => break Ok(()),
            },
            Some(event) = events.recv() => {
                app.on_event(event);
                while let Ok(event) = events.try_recv() {
                    app.on_event(event);
                }
            }
            _ = tick.tick() => app.on_tick(),
        }

        app.pump();
        if app.quit {
            break Ok(());
        }
    };

    ratatui::restore();
    result
}
