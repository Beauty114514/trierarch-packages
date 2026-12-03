use anyhow::{bail, ensure, Context, Result};
use std::env;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

mod runtime_client;

use runtime_client::Response;

pub fn run(arguments: Vec<std::ffi::OsString>) -> Result<()> {
    let files_directory = env::var_os("TRIERARCH_FILES_DIR")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("TRIERARCH_FILES_DIR is not set"))?;
    let arguments: Vec<String> = arguments
        .into_iter()
        .map(|argument| {
            argument
                .into_string()
                .map_err(|_| anyhow::anyhow!("arguments must be UTF-8"))
        })
        .collect::<Result<_>>()?;

    match arguments.as_slice() {
        [command] if command == "--help" || command == "help" => print_usage(),
        [command] if command == "setup" => setup_rootfs(&files_directory, "proot"),
        [command, flag, runtime] if command == "setup" && flag == "--runtime" => {
            setup_rootfs(&files_directory, runtime)
        }
        [command] if command == "list" => list_profiles(&files_directory),
        [command] if command == "status" => {
            print_response(runtime_client::request(&files_directory, "status", &[])?)
        }
        [command, id] if command == "status" => {
            validate_profile_id(id)?;
            print_response(runtime_client::request(&files_directory, "status", &[id])?)
        }
        [command, id] if command == "logs" => {
            validate_profile_id(id)?;
            print_response(runtime_client::request(&files_directory, "logs.tail", &[id, "200"])?)
        }
        [command, id] if command == "create" => create_profile(&files_directory, id),
        [command, id] if command == "config" => edit_profile(&files_directory, id),
        [command, id] if command == "delete" => delete_profile(&files_directory, id),
        [command, id] if command == "run" => {
            validate_profile_id(id)?;
            print_response(runtime_client::request(&files_directory, "run", &[id])?)
        }
        [command, id] if command == "open" => {
            validate_profile_id(id)?;
            print_response(runtime_client::request(&files_directory, "open", &[id])?)
        }
        [command] if command == "stop" => {
            print_response(runtime_client::request(&files_directory, "stop", &[])?)
        }
        [command, id] if command == "stop" => {
            validate_profile_id(id)?;
            print_response(runtime_client::request(&files_directory, "stop", &[id])?)
        }
        [command, archive, name_flag, name]
            if command == "import" && name_flag == "--name" =>
        {
            import_rootfs(&files_directory, archive, name)
        }
        [command, name] if command == "remove" => remove_proot(&files_directory, name),
        [command, ..] if command.starts_with("--") => {
            print_usage()?;
            bail!(
                "'{command}' is no longer supported; commands are now subcommands, e.g. 'trierarch run ID'"
            )
        }
        _ => {
            print_usage()?;
            bail!("invalid arguments")
        }
    }
}

/// Maps a typed core failure to the process exit code the CLI reports.
pub fn exit_code(error: &anyhow::Error) -> i32 {
    error
        .downcast_ref::<runtime_client::ControlError>()
        .map(runtime_client::ControlError::exit_code)
        .unwrap_or(1)
}

fn print_response(response: Response) -> Result<()> {
    println!("{}", response.message);
    Ok(())
}

fn print_usage() -> Result<()> {
    println!(
        "usage:\n  trierarch setup [--runtime proot|chroot|droidspaces]\n  trierarch list\n  trierarch status [ID]\n  trierarch logs ID\n  trierarch create ID\n  trierarch config ID\n  trierarch delete ID\n  trierarch run ID\n  trierarch open ID\n  trierarch stop [ID]\n  trierarch import ARCHIVE.tar.xz --name NAME\n  trierarch remove NAME"
    );
    Ok(())
}

fn list_profiles(files_directory: &Path) -> Result<()> {
    let response = runtime_client::request(files_directory, "documents.list", &[])?;
    if response.message.is_empty() {
        println!("No profiles.");
    } else {
        println!("{}", response.message);
    }
    Ok(())
}

fn create_profile(files_directory: &Path, id: &str) -> Result<()> {
    validate_profile_id(id)?;
    let response = runtime_client::request(files_directory, "documents.create", &[id])?;
    println!("{}", response.message);
    println!("Edit it with: trierarch config {id}");
    Ok(())
}

fn edit_profile(files_directory: &Path, id: &str) -> Result<()> {
    validate_profile_id(id)?;
    let document = runtime_client::request(files_directory, "documents.read", &[id])?;
    let revision = document
        .revision
        .context("Trierarch returned no profile revision")?;
    let original = document
        .text
        .context("Trierarch returned no profile text")?;
    let temporary = env::temp_dir().join(format!("trierarch-{id}-{}.toml", std::process::id()));
    fs::write(&temporary, original)
        .with_context(|| format!("create editable copy {}", temporary.display()))?;
    let editor = env::var_os("EDITOR").unwrap_or_else(|| "vi".into());
    let status = Command::new(&editor)
        .arg(&temporary)
        .status()
        .map_err(|error| {
            anyhow::anyhow!(
                "could not start editor {}: {error}; the original profile was not changed\nEdited copy kept at: {}",
                Path::new(&editor).display(),
                temporary.display(),
            )
        })?;
    ensure!(
        status.success(),
        "editor exited with {status}; the original profile was not changed\nEdited copy kept at: {}",
        temporary.display(),
    );

    let edited = fs::read_to_string(&temporary)
        .with_context(|| format!("read edited profile {}", temporary.display()))?;
    let saved = runtime_client::request(
        files_directory,
        "documents.save",
        &[id, revision.as_str(), edited.as_str()],
    )
    .map_err(|error| {
        error.context(format!(
            "Configuration was not saved; edited copy kept at: {}",
            temporary.display(),
        ))
    })?;
    let _ = fs::remove_file(&temporary);
    println!("{}", saved.message);
    Ok(())
}

fn delete_profile(files_directory: &Path, id: &str) -> Result<()> {
    validate_profile_id(id)?;
    let document = runtime_client::request(files_directory, "documents.read", &[id])?;
    let revision = document
        .revision
        .context("Trierarch returned no profile revision")?;
    confirm(&format!("Delete profile '{id}'?"))?;
    let response = runtime_client::request(
        files_directory,
        "documents.delete",
        &[id, revision.as_str()],
    )?;
    println!("{}", response.message);
    Ok(())
}

fn validate_profile_id(id: &str) -> Result<()> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
    ensure!(
        valid,
        "profile id must use lowercase English letters, digits, '-' and start with a letter"
    );
    Ok(())
}

fn require_root_for_setup() -> Result<()> {
    let check = Command::new("su")
        .args(["-c", "id -u"])
        .output()
        .context("check root access with su")?;
    ensure!(
        check.status.success() && check.stdout.starts_with(b"0"),
        "chroot setup requires root; run it on a rooted device or use --runtime proot"
    );
    Ok(())
}

fn setup_progress(phase: &mut String, last_percent: &mut u64, event: crate::setup::SetupProgress) {
    let (label, done, total) = match event {
        crate::setup::SetupProgress::Download(progress) => {
            ("Downloading", progress.downloaded, progress.total)
        }
        crate::setup::SetupProgress::Import(progress) => {
            ("Extracting", progress.read_bytes, progress.total_bytes)
        }
    };
    if phase != label {
        if !phase.is_empty() {
            eprintln!();
        }
        *phase = label.to_string();
        eprintln!("{label}...");
    }
    if !io::stderr().is_terminal() {
        return;
    }
    let percent = if total == 0 {
        0
    } else {
        (done.saturating_mul(100) / total).min(100)
    };
    if percent == *last_percent {
        return;
    }
    *last_percent = percent;
    let filled = (percent / 10) as usize;
    eprint!(
        "\r  [{}{}] {:>3}%  {}/{}",
        "#".repeat(filled.min(10)),
        "-".repeat(10 - filled.min(10)),
        percent,
        format_bytes_short(done),
        format_bytes_short(total),
    );
    let _ = io::stderr().flush();
}

fn setup_rootfs(files_directory: &Path, runtime: &str) -> Result<()> {
    if runtime == "chroot" || runtime == "droidspaces" {
        require_root_for_setup()?;
    } else {
        ensure!(
            runtime == "proot",
            "runtime '{runtime}' is not implemented yet; available: proot, chroot, droidspaces"
        );
    }

    let mut phase = String::new();
    let mut last_percent = u64::MAX;
    let result = match runtime {
        "chroot" => crate::setup::setup_chroot(files_directory, |event| {
            setup_progress(&mut phase, &mut last_percent, event);
        }),
        "droidspaces" => crate::setup::setup_droidspaces(files_directory, |event| {
            setup_progress(&mut phase, &mut last_percent, event);
        }),
        _ => crate::setup::setup_proot(files_directory, |event| {
            setup_progress(&mut phase, &mut last_percent, event);
        }),
    };
    if !phase.is_empty() {
        eprintln!();
    }
    let result = result?;
    println!("Rootfs: {}", result.rootfs.display());
    for profile in &result.profiles {
        if profile.created {
            println!("Created profile: {}", profile.id);
        } else {
            println!("Profile already exists: {}", profile.id);
        }
    }
    if let Some(first) = result.profiles.first() {
        println!("Run: trierarch run {}", first.id);
    }
    Ok(())
}

fn import_rootfs(files_directory: &Path, archive: &str, name: &str) -> Result<()> {
    let terminal = io::stderr().is_terminal();
    let mut last_draw = Instant::now()
        .checked_sub(Duration::from_secs(1))
        .unwrap_or_else(Instant::now);
    let mut last_percent = u64::MAX;
    let mut last_progress: Option<crate::rootfs::ImportProgress> = None;
    let mut said_started = false;
    let started = Instant::now();
    let columns = terminal_columns();

    let result = crate::rootfs::import_xz_tar_with_progress(
        Path::new(archive),
        files_directory,
        name,
        |progress| {
            last_progress = Some(progress);
            if !terminal {
                return;
            }
            if !said_started {
                eprintln!("Importing PRoot environment '{name}'...");
                said_started = true;
            }
            let percent = if progress.total_bytes == 0 {
                0
            } else {
                (progress.read_bytes.saturating_mul(100) / progress.total_bytes).min(100)
            };
            if percent == last_percent && last_draw.elapsed() < Duration::from_millis(100) {
                return;
            }
            if last_draw.elapsed() < Duration::from_millis(100) && percent < 100 {
                return;
            }
            last_draw = Instant::now();
            last_percent = percent;
            let bar_width = if columns >= 70 { 20 } else { 10 };
            let filled = ((percent as usize).saturating_mul(bar_width) / 100).min(bar_width);
            let bar = format!(
                "{}{}",
                "#".repeat(filled),
                "-".repeat(bar_width - filled)
            );
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            let speed = progress.read_bytes as f64 / elapsed;
            let eta = if speed > 0.0 {
                ((progress.total_bytes.saturating_sub(progress.read_bytes)) as f64 / speed) as u64
            } else {
                0
            };
            let mut line = format!(
                "\r[{}] {:>3}%  {}/{}",
                bar,
                percent,
                format_bytes_short(progress.read_bytes),
                format_bytes_short(progress.total_bytes),
            );
            if columns >= 70 {
                line.push_str(&format!(
                    "  {}/s  ETA {}",
                    format_bytes_short(speed as u64),
                    format_duration(eta)
                ));
            }
            eprint!("{line}");
            let _ = io::stderr().flush();
        },
    );
    if terminal && said_started {
        if let Some(progress) = last_progress {
            let bar_width = if columns >= 70 { 20 } else { 10 };
            eprintln!(
                "\r[{}] 100%  {}/{}",
                "#".repeat(bar_width),
                format_bytes_short(progress.read_bytes),
                format_bytes_short(progress.total_bytes),
            );
        }
        eprintln!();
    }
    let path = result?;
    println!("Imported PRoot environment: {}", path.display());
    Ok(())
}

fn terminal_columns() -> usize {
    let mut size = unsafe { std::mem::zeroed::<libc::winsize>() };
    let result = unsafe { libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, &mut size) };
    if result == 0 && size.ws_col > 0 {
        size.ws_col as usize
    } else {
        80
    }
}

fn format_bytes_short(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let value = bytes as f64;
    if value >= GIB {
        format!("{:.1}G", value / GIB)
    } else if value >= MIB {
        format!("{:.0}M", value / MIB)
    } else if value >= KIB {
        format!("{:.0}K", value / KIB)
    } else {
        format!("{bytes}B")
    }
}

fn format_duration(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{}h{}m", seconds / 3600, (seconds % 3600) / 60)
    } else if seconds >= 60 {
        format!("{}m{}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

fn remove_proot(files_directory: &Path, name: &str) -> Result<()> {
    confirm(&format!("Remove PRoot environment '{name}' and all of its data?"))?;
    print_response(runtime_client::request(
        files_directory,
        "documents.remove",
        &[name],
    )?)
}

fn confirm(question: &str) -> Result<()> {
    eprint!("{question} [y/N] ");
    io::stderr().flush().context("flush confirmation prompt")?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).context("read confirmation")?;
    ensure!(
        matches!(answer.trim(), "y" | "Y" | "yes" | "YES"),
        "cancelled"
    );
    Ok(())
}
