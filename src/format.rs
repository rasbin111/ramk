//! Run an external formatter: text goes in on stdin, formatted text comes out.
use crate::config::Formatter;
use std::{
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(5);

/// `{file}` in the arguments becomes the path, so formatters can pick a style.
pub fn run(formatter: &Formatter, file: &Path, text: &str) -> Result<String, String> {
    let args = formatter.args.iter().map(|a| a.replace("{file}", &file.to_string_lossy()));
    let mut child = Command::new(&formatter.command)
        .args(args)
        .current_dir(file.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("{} is not installed", formatter.command),
            _ => format!("{}: {e}", formatter.command),
        })?;

    // Feed and drain on threads so a full pipe cannot block the formatter.
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let input = text.to_owned();
    thread::spawn(move || {
        let _ = stdin.write_all(input.as_bytes());
    });
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    let out = thread::spawn(move || {
        let mut s = String::new();
        stdout.read_to_string(&mut s).map(|_| s)
    });
    let err = thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });

    let deadline = Instant::now() + TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} took too long", formatter.command));
            }
        }
    };
    let out = out.join().map_err(|_| "reader failed")?.map_err(|e| e.to_string())?;
    let err = err.join().unwrap_or_default();
    if !status.success() {
        let reason = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("it failed");
        return Err(format!("{}: {reason}", formatter.command));
    }
    if out.is_empty() && !text.is_empty() {
        return Err("the formatter printed nothing".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn pipes_text_through_a_command() {
        let upper = Formatter { command: "tr".into(), args: vec!["a-z".into(), "A-Z".into()] };
        assert_eq!(run(&upper, Path::new("/tmp/x.txt"), "hello\n").unwrap(), "HELLO\n");
        let missing = Formatter { command: "no-such-formatter".into(), args: vec![] };
        assert!(run(&missing, Path::new("/tmp/x.txt"), "a").unwrap_err().contains("not installed"));
        let failing = Formatter { command: "false".into(), args: vec![] };
        assert!(run(&failing, Path::new("/tmp/x.txt"), "a").is_err());
    }
}
