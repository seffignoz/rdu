mod file_action;
mod model;
mod scan;
mod ui;

use clap::Parser;
use model::{Browser, View, parse_size, safe_label, size};
use scan::{Options, Snapshot};
use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    sync::atomic::AtomicUsize,
};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Directory or mount point to scan
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Minimum size for the two newest views
    #[arg(long, default_value = "100MiB", value_parser = parse_size)]
    min_size: u64,
    /// Measure logical length instead of allocated disk blocks
    #[arg(short = 'a', long)]
    apparent_size: bool,
    /// Include mounted filesystems below the scan root
    #[arg(long)]
    cross_file_systems: bool,
    /// Initial TUI view or ranking to print
    #[arg(long, value_enum, default_value = "browse")]
    view: View,
    /// Print the selected view as tab-separated rows
    #[arg(short = 'n', long)]
    non_interactive: bool,
}

fn run() -> io::Result<()> {
    let args = Args::parse();
    let root = args
        .path
        .canonicalize()
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", args.path.display())))?;
    if !root.is_dir() {
        return Err(io::Error::other("scan path must be a directory"));
    }
    let options = Options {
        apparent: args.apparent_size,
        cross: args.cross_file_systems,
    };
    if args.non_interactive || !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        let app = Browser::new(
            Snapshot::read(root, options, &AtomicUsize::new(0))?,
            args.min_size,
            args.view,
        );
        let mut out = io::BufWriter::new(io::stdout().lock());
        writeln!(out, "BYTES\tSIZE\tCREATED\tPATH")?;
        for &id in app.rows.iter() {
            let n = &app.scan.nodes[id];
            writeln!(
                out,
                "{}\t{}\t{}\t{}",
                n.bytes,
                size(n.bytes),
                ui::date(n.created),
                safe_label(&app.scan.relative(id).to_string_lossy())
            )?;
        }
        out.flush()?;
        if let Some(err) = app.scan.first_error {
            eprintln!(
                "rdu: partial scan, {} read errors. First: {}",
                app.scan.errors,
                safe_label(&err)
            );
        }
        Ok(())
    } else {
        ui::run(root, options, args.min_size, args.view)
    }
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rdu: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
