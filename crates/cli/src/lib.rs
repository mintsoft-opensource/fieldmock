mod mcp;
mod poll;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use fieldmock_engine::{Origin, Session, sample};
use serde_json::{Value as Json, json};

/// Modbus devices with any memory map, without the hardware
#[derive(Parser)]
#[command(name = "fieldmock", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create a folder with example maps and devices
    Init { folder: PathBuf },
    /// Start every device in a folder and keep running until Ctrl+C
    Run {
        folder: PathBuf,
        /// Stop values from changing, so outside readings can be compared
        #[arg(long)]
        freeze: bool,
    },
    /// Check every map in a folder
    Validate { folder: PathBuf },
    /// Read devices with a map, or compare readings from your collector. Exits with 1 on any difference
    #[command(group = clap::ArgGroup::new("side").required(true))]
    Verify {
        folder: PathBuf,
        /// The map the reading side is configured with
        #[arg(long, group = "side")]
        reader: Option<String>,
        /// CSV (device,point,value) or JSON written by your collector
        #[arg(long, group = "side")]
        readings: Option<PathBuf>,
        /// Only these devices
        #[arg(long, requires = "reader")]
        device: Vec<String>,
        /// Allowed absolute difference for numbers
        #[arg(long, requires = "readings")]
        tolerance: Option<f64>,
        /// Print the full report as JSON
        #[arg(long)]
        json: bool,
    },
    /// Connect to a Modbus, S7, MC, FINS, MEWTOCOL, ADS, EtherNet/IP, OPC UA, BACnet, IEC 104, MQTT, HTTP, CoAP, DNP3, DL/T 645, CJ/T 188, IEC 61850, MTConnect, Mettler Toledo, DL/T 698.45, Q/GDW 1376.1, SL 651, Sparkplug B, FANUC FOCAS2, Open Protocol, DDS, GB/T 28181 or custom frame device like a collector and read or write its points one by one
    Poll {
        folder: PathBuf,
        /// Id of the device in workspace.yaml
        #[arg(long)]
        device: String,
        /// Read every point again after this many seconds, until Ctrl+C
        #[arg(long)]
        every: Option<f64>,
        /// Serial port of this computer to read through, for a device set to a serial port. Uses the port in its settings if left out
        #[arg(long)]
        serial: Option<String>,
        /// Language of the messages, such as ko, ja or pt-BR
        #[arg(long, default_value = "en")]
        lang: String,
    },
    /// Run one MCP tool without MCP, for scripts and AI agents that have a shell. Prints JSON
    Call {
        /// Name of the tool. Leave it out to list every tool with its arguments
        tool: Option<String>,
        /// Arguments as a JSON object, or - to read them from stdin
        #[arg(default_value = "{}")]
        arguments: String,
        /// Folder to work on. Without it, the command controls the open FieldMock app
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
    /// Serve the Model Context Protocol on stdin/stdout
    Mcp {
        /// Folder to work on. Without it, the server controls the open FieldMock app
        #[arg(long)]
        workspace: Option<PathBuf>,
    },
}

pub fn is_command(argument: &str) -> bool {
    [
        "init",
        "run",
        "validate",
        "verify",
        "poll",
        "call",
        "mcp",
        "help",
        "--help",
        "-h",
        "--version",
        "-V",
    ]
    .contains(&argument)
}

pub fn run(args: impl IntoIterator<Item = OsString>) -> ExitCode {
    let cli = Cli::try_parse_from(args).unwrap_or_else(|error| error.exit());
    let runtime = tokio::runtime::Runtime::new().expect("cannot start the async runtime");
    let result = runtime.block_on(execute(cli.command));
    // 표준 입력을 읽는 스레드는 끝나지 않으므로 기다리지 않는다
    runtime.shutdown_background();
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}

async fn execute(command: Command) -> Result<bool, String> {
    match command {
        Command::Init { folder } => {
            sample::create(&folder)?;
            println!("Created {}. Next: fieldmock run {}", folder.display(), folder.display());
            Ok(true)
        }
        Command::Run { folder, freeze } => run_devices(&folder, freeze).await,
        Command::Validate { folder } => validate(&folder).await,
        Command::Verify {
            folder,
            reader,
            readings,
            device,
            tolerance,
            json,
        } => {
            let report = match (reader, readings) {
                (Some(reader), _) => read_with_map(&folder, &reader, device).await?,
                (None, Some(path)) => {
                    let text = std::fs::read_to_string(&path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
                    let session = Session::open(&folder, Origin::Tool, false)?;
                    session
                        .call("compare_readings", json!({"text": text, "tolerance": tolerance}))
                        .await?
                }
                (None, None) => unreachable!("clap requires one of them"),
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
            } else {
                print_report(&report);
            }
            Ok(report["passed"] == true)
        }
        Command::Poll {
            folder,
            device,
            every,
            serial,
            lang,
        } => poll::run(&folder, &device, every, serial.as_deref(), &lang).await,
        Command::Call {
            tool,
            arguments,
            workspace,
        } => {
            let Some(tool) = tool else {
                println!("{}", serde_json::to_string_pretty(&mcp::tools()).unwrap_or_default());
                return Ok(true);
            };
            let text = if arguments == "-" {
                std::io::read_to_string(std::io::stdin()).map_err(|error| error.to_string())?
            } else {
                arguments
            };
            let arguments: Json = serde_json::from_str(&text).map_err(|error| format!("the arguments are not JSON: {error}"))?;
            let session = follow(workspace)?;
            let result = mcp::run(&session, &tool, arguments).await;
            session.close().await;
            println!("{}", serde_json::to_string_pretty(&result?).unwrap_or_default());
            Ok(true)
        }
        Command::Mcp { workspace } => {
            mcp::serve(follow(workspace)?).await?;
            Ok(true)
        }
    }
}

fn follow(workspace: Option<PathBuf>) -> Result<Session, String> {
    match workspace {
        Some(folder) => Session::open(&folder, Origin::Tool, true),
        None => Ok(Session::follow_app()),
    }
}

async fn run_devices(folder: &Path, freeze: bool) -> Result<bool, String> {
    let session = Session::open(folder, Origin::Tool, true)?;
    let snapshot = session.call("snapshot", json!({})).await?;
    if !session.is_owner().await {
        return Err("this folder is already open in the app or another `fieldmock run`".into());
    }
    if let Some(error) = snapshot["devicesError"].as_str() {
        return Err(format!("workspace.yaml: {error}"));
    }
    if freeze {
        session.call("freeze_values", json!({})).await?;
    }
    let result = session.call("start_all", json!({})).await?;
    for error in result["errors"].as_array().into_iter().flatten() {
        eprintln!("error: {}: {}", text(&error["id"]), text(&error["error"]));
    }
    if result["started"] == 0 {
        session.close().await;
        return Err("no device was started".into());
    }
    let snapshot = session.call("snapshot", json!({})).await?;
    for device in snapshot["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|device| device["running"] == true)
    {
        let config = &device["config"];
        println!(
            "{}  {}  {}:{} unit {}  map {}",
            text(&config["id"]),
            config["protocol"].as_str().unwrap_or("modbus-tcp"),
            text(&config["host"]),
            config["port"],
            config["unitId"],
            text(&config["map"])
        );
    }
    println!("Running. Press Ctrl+C to stop.");
    tokio::signal::ctrl_c().await.map_err(|error| error.to_string())?;
    session.close().await;
    Ok(true)
}

async fn validate(folder: &Path) -> Result<bool, String> {
    let session = Session::open(folder, Origin::Tool, true)?;
    let snapshot = session.call("snapshot", json!({})).await?;
    let mut ok = true;
    for map in snapshot["brokenMaps"].as_array().into_iter().flatten() {
        ok = false;
        println!("FAIL {}: {}", text(&map["id"]), text(&map["error"]));
    }
    if let Some(error) = snapshot["devicesError"].as_str() {
        ok = false;
        println!("FAIL workspace.yaml: {error}");
    }
    for map in snapshot["maps"].as_array().into_iter().flatten() {
        let id = text(&map["id"]);
        let details = session.call("get_map", json!({"id": id})).await?;
        let mut problems: Vec<String> = details["issues"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|issue| text(&issue["message"]))
            .collect();
        problems.extend(details["error"].as_str().map(String::from));
        if problems.is_empty() {
            println!("ok   {id} ({} points)", map["points"]);
        } else {
            ok = false;
            println!("FAIL {id}");
            problems.iter().for_each(|problem| println!("     {problem}"));
        }
    }
    Ok(ok)
}

async fn read_with_map(folder: &Path, reader: &str, devices: Vec<String>) -> Result<Json, String> {
    let session = Session::open(folder, Origin::Tool, true)?;
    session.call("snapshot", json!({})).await?;
    if session.is_owner().await {
        if devices.is_empty() {
            let started = session.call("start_all", json!({})).await?;
            if let Some(error) = started["errors"].as_array().and_then(|errors| errors.first()) {
                return Err(format!("{}: {}", text(&error["id"]), text(&error["error"])));
            }
        }
        for device in &devices {
            session.call("start_device", json!({"id": device})).await?;
        }
    }
    let report = session.call("verify", json!({"reader": reader, "devices": devices})).await;
    session.close().await;
    report
}

fn print_report(report: &Json) {
    for device in report["devices"].as_array().into_iter().flatten() {
        let mark = if device["passed"] == true { "ok  " } else { "FAIL" };
        println!("{mark} {} ({}/{})", text(&device["device"]), device["matched"], device["total"]);
        for row in device["rows"].as_array().into_iter().flatten() {
            let causes: Vec<String> = row["causes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|cause| {
                    format!(
                        "{} {} (device: {})",
                        text(&cause["kind"]),
                        text(&cause["reader"]),
                        text(&cause["device"])
                    )
                })
                .collect();
            if row["status"] == "match" && causes.is_empty() {
                continue;
            }
            let label = match (row["status"] == "match", row["certain"] == true || causes.is_empty()) {
                (true, _) => "same value by chance, but ",
                (false, false) => "maybe ",
                (false, true) => "",
            };
            let note = [causes.join(", "), text(&row["detail"])]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("; ");
            println!(
                "     {}: {} expected {} got {}  {label}{note}",
                text(&row["point"]),
                text(&row["status"]),
                row["expected"].as_str().unwrap_or("-"),
                row["actual"].as_str().unwrap_or("-")
            );
        }
    }
}

fn text(value: &Json) -> String {
    value.as_str().unwrap_or_default().to_string()
}
