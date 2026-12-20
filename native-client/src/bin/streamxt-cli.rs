//! `streamxt-cli`: the same engine as the GUI, for scripting, servers and debugging.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};

use streamxt::activity as ui;
use streamxt::audio::{self, AudioOptions, DeviceChoice};
use streamxt::backend::Credentials;
use streamxt::backend::api;
use streamxt::broadcast::encoder::{PipelineKind, VideoPlan};
use streamxt::broadcast::probe;
use streamxt::broadcast::session::{self, LiveOptions, Output, Phase};
use streamxt::model::Quality;
use streamxt::platform::display::{detect_display, list_displays};
use streamxt::platform::ffmpeg;

#[derive(Parser)]
#[command(name = "streamxt-cli", version, about = "StreamXT native streaming client")]
struct Cli {
    /// Path to ffmpeg (defaults: FFMPEG_PATH, next to this program, PATH).
    #[arg(long, global = true)]
    ffmpeg: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List screens, microphones and speakers.
    Devices,
    /// Find the cheapest working capture/encode pipeline (and optionally benchmark them all).
    Probe {
        #[command(flatten)]
        video: VideoArgs,
        /// Measure the CPU cost of every pipeline that works here.
        #[arg(long)]
        bench: bool,
    },
    /// Sign in to StreamXT and remember the session.
    Login {
        #[arg(long, default_value = "http://localhost:4000")]
        api: String,
        #[arg(long)]
        email: String,
        /// Read the password from this environment variable instead of prompting.
        #[arg(long)]
        password_env: Option<String>,
    },
    /// Forget the saved session.
    Logout,
    /// Go live.
    Live {
        /// Destination: youtube:KEY or rtmp://server/app/KEY. Repeat to multistream (up to 5).
        #[arg(long = "target")]
        targets: Vec<String>,
        #[arg(long)]
        title: Option<String>,
        /// Push straight to this RTMP URL from this PC (no StreamXT account needed).
        #[arg(long, conflicts_with_all = ["targets", "ticket"])]
        rtmp: Option<String>,
        /// Use an existing stream ticket (development).
        #[arg(long, requires = "ingest")]
        ticket: Option<String>,
        /// Ingest server URL for --ticket.
        #[arg(long)]
        ingest: Option<String>,
        /// End the stream after this many seconds live.
        #[arg(long)]
        seconds: Option<u64>,
        #[command(flatten)]
        common: LiveArgs,
    },
    /// Record locally with the exact live pipeline (.flv or .mkv), to check quality and sync.
    Record {
        file: PathBuf,
        /// Stop after this many seconds.
        #[arg(long)]
        seconds: Option<u64>,
        #[command(flatten)]
        common: LiveArgs,
    },
}

#[derive(Args, Clone)]
struct VideoArgs {
    #[arg(long, value_enum, default_value = "720p30")]
    quality: Quality,
    /// Screen index (see `devices`).
    #[arg(long, default_value_t = 0)]
    display: u32,
}

#[derive(Args, Clone)]
struct LiveArgs {
    #[command(flatten)]
    video: VideoArgs,
    /// Override the video bitrate (kbit/s).
    #[arg(long)]
    bitrate: Option<u32>,
    /// Force a pipeline instead of auto-detecting.
    #[arg(long, value_enum)]
    pipeline: Option<PipelineKind>,
    /// Re-test encoders instead of using the cached choice.
    #[arg(long)]
    reprobe: bool,
    /// Microphone: "default", "none", or part of the device name.
    #[arg(long, default_value = "default")]
    mic: String,
    /// Desktop audio (speaker loopback): "default", "none", or part of the device name.
    #[arg(long, default_value = "default")]
    desktop_audio: String,
    #[arg(long, default_value_t = 1.0)]
    mic_gain: f32,
    #[arg(long, default_value_t = 1.0)]
    desktop_gain: f32,
    /// Hide the mouse cursor.
    #[arg(long)]
    no_cursor: bool,
    /// Most media allowed to queue on a slow uplink before frames are dropped (ms).
    #[arg(long, default_value_t = 3000)]
    max_latency_ms: u64,
}

fn main() {
    streamxt::install_crypto();
    ui::enable_console();
    ui::enable_ansi();
    let cli = Cli::parse();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("tokio runtime");
    if let Err(e) = rt.block_on(run(cli)) {
        ui::end_status();
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Devices => {
            let ff = ffmpeg::locate(cli.ffmpeg.as_deref())?;
            println!("Screens:");
            for d in list_displays(&ff).await {
                println!("  {}  {}x{}", d.index, d.width, d.height);
            }
            let (mics, speakers) = audio::list_devices();
            println!("Microphones:");
            let show =
                |(name, default): &(String, bool)| println!("  {name}{}", if *default { "  (default)" } else { "" });
            mics.iter().for_each(show);
            println!("Desktop audio (speaker loopback):");
            speakers.iter().for_each(show);
            Ok(())
        }
        Command::Probe { video, bench } => {
            let ff = ffmpeg::locate(cli.ffmpeg.as_deref())?;
            let display = detect_display(&ff, video.display).await?;
            println!(
                "Screen {}: {}x{}  FFmpeg: {}",
                display.index,
                display.width,
                display.height,
                ffmpeg::version(&ff)?
            );
            let best = probe::select_pipeline(&ff, display, video.quality, true, |kind, r| match r {
                Ok(()) => println!("  ✓ {kind}"),
                Err(e) => println!("  ✗ {kind:<13} {}", truncate(e, 90)),
            })
            .await?;
            let plan = VideoPlan::new(best, display, video.quality, None);
            println!(
                "\nUsing {best}{} → {}x{}@{}",
                if best.zero_copy() { " (zero-copy: frames never leave the GPU)" } else { "" },
                plan.out_width,
                plan.out_height,
                plan.fps
            );
            if bench {
                println!("\nBenchmarking 5 s each (FFmpeg CPU time; 1000 ms/s = one core):");
                let ff2 = ff.clone();
                let results =
                    tokio::task::spawn_blocking(move || probe::bench_all(&ff2, display, video.quality, 5.0)).await?;
                for r in results {
                    match r.outcome {
                        Ok(n) => println!(
                            "  {:<13} {:>6.0} ms/s  {:>5.1}% of machine",
                            r.kind, n.cpu_ms_per_sec, n.machine_cpu_pct
                        ),
                        Err(e) => println!("  {:<13} failed: {}", r.kind, truncate(&e, 70)),
                    }
                }
            }
            Ok(())
        }
        Command::Login { api, email, password_env } => {
            let password = match password_env {
                Some(var) => std::env::var(&var).with_context(|| format!("{var} is not set"))?,
                None => rpassword::prompt_password("Password: ")?,
            };
            let creds = api::login(&api, &email, &password).await?;
            creds.save()?;
            println!("Signed in as {email}");
            Ok(())
        }
        Command::Logout => {
            if let Some(c) = Credentials::load() {
                api::sign_out(&c).await;
            }
            Credentials::delete();
            println!("Signed out");
            Ok(())
        }
        Command::Live { targets, title, rtmp, ticket, ingest, seconds, common } => {
            let output = if let Some(url) = rtmp {
                Output::Rtmp(url)
            } else if let Some(ticket) = ticket {
                Output::Ingest { url: ingest.expect("clap requires --ingest"), ticket }
            } else {
                if targets.is_empty() {
                    bail!("Give at least one --target (youtube:KEY or rtmp://server/app/KEY), or --rtmp URL");
                }
                let targets = targets.iter().map(|t| api::Target::parse(t)).collect::<Result<Vec<_>>>()?;
                let mut creds = Credentials::load()
                    .context("Not signed in. Run `streamxt-cli login --email you@example.com` first")?;
                let session = api::create_session(&mut creds, &targets, common.video.quality, title.as_deref()).await?;
                ui::log(format!(
                    "Session {} → {} destination(s) via {}",
                    session.session_id, session.target_count, session.ingest_url
                ));
                Output::Ingest { url: session.ingest_url, ticket: session.ticket }
            };
            go(cli.ffmpeg, common, output, seconds.map(Duration::from_secs)).await
        }
        Command::Record { file, seconds, common } => {
            go(cli.ffmpeg, common, Output::File(file), seconds.map(Duration::from_secs)).await
        }
    }
}

async fn go(ffmpeg_path: Option<PathBuf>, args: LiveArgs, output: Output, limit: Option<Duration>) -> Result<()> {
    let ff = ffmpeg::locate(ffmpeg_path.as_deref())?;
    let display = detect_display(&ff, args.video.display).await?;
    let kind = match args.pipeline {
        Some(k) => k,
        None => {
            probe::select_pipeline(&ff, display, args.video.quality, args.reprobe, |kind, r| {
                if let Err(e) = r {
                    ui::log(format!("  ✗ {kind}: {}", truncate(e, 80)));
                }
            })
            .await?
        }
    };
    let mut plan = VideoPlan::new(kind, display, args.video.quality, args.bitrate);
    plan.draw_mouse = !args.no_cursor;

    let handle = session::start(
        LiveOptions {
            ffmpeg: ff,
            source: session::Source::Screen {
                plan,
                audio: AudioOptions {
                    mic: DeviceChoice::parse(&args.mic),
                    desktop: DeviceChoice::parse(&args.desktop_audio),
                    mic_gain: args.mic_gain,
                    desktop_gain: args.desktop_gain,
                },
            },
            output,
            record: None,
            max_latency: Duration::from_millis(args.max_latency_ms),
        },
        &tokio::runtime::Handle::current(),
    );

    let started = std::time::Instant::now();
    let mut ctrl_c = std::pin::pin!(tokio::signal::ctrl_c());
    let mut stopping = false;
    loop {
        tokio::select! {
            _ = &mut ctrl_c, if !stopping => {
                stopping = true;
                ui::end_status();
                ui::log("Stopping…");
                handle.stop();
            }
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
        if let Some(limit) = limit
            && !stopping
            && (handle.status().uptime() >= limit || started.elapsed() >= limit + Duration::from_secs(30))
        {
            stopping = true;
            handle.stop();
        }
        let s = handle.status();
        if handle.is_finished() {
            ui::end_status();
            return match s.phase {
                Phase::Failed => bail!(s.message.unwrap_or_else(|| "stream failed".into())),
                _ => {
                    println!("Stream ended after {}", ui::clock(s.uptime().as_secs()));
                    Ok(())
                }
            };
        }
        ui::status(status_line(&s));
    }
}

fn status_line(s: &session::LiveStatus) -> String {
    let phase = match s.phase {
        Phase::Starting => "◌ starting",
        Phase::Connecting => "◌ connecting",
        Phase::Live => "\x1b[31m●\x1b[0m LIVE",
        Phase::Reconnecting => "\x1b[33m◌\x1b[0m reconnecting",
        Phase::Stopping => "◌ stopping",
        Phase::Ended => "■ ended",
        Phase::Failed => "✗ failed",
    };
    let meters: String = s.audio.iter().map(|m| format!(" {} {}", m.role, ui::meter(m.level))).collect();
    let net = if s.sent_bytes > 0 {
        format!(" | up {:.0} kbps | buf {} ms", s.send_kbps, s.queue.queued_ms)
    } else {
        String::new()
    };
    format!(
        "{phase} {} | {:.0} fps | enc {:.0} kbps{net} | drop {}{meters}",
        ui::clock(s.uptime().as_secs()),
        s.encoder.fps,
        s.encoder.bitrate_kbps,
        s.queue.dropped_frames + s.encoder.drop_frames,
    )
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { format!("{}…", s.chars().take(n).collect::<String>()) }
}
