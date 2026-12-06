//! shhtack's hooks in one binary: `shhtack-hooks <hook>` reads the hook event as JSON on stdin and
//! prints the hook's JSON output (or nothing). Run through `bin/shhtack-hook`, which builds it on first use.

mod hooks;
mod out;
mod shell;

use std::io::Read;
use std::panic;

fn main() {
    let name = std::env::args().nth(1).unwrap_or_default();
    // bin/shhtack-hook runs a binary only after it has answered this.
    if name == "--version" {
        println!("shhtack-hooks {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    let mut raw = String::new();
    let _ = std::io::stdin().read_to_string(&mut raw);
    let event: serde_json::Value = serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);

    // A guard that crashes must not let the command through: fail closed with the reason.
    panic::set_hook(Box::new(|_| {}));
    let result = panic::catch_unwind(|| hooks::run(&name, &event));
    let output = match result {
        Ok(output) => output,
        Err(cause) => {
            let what = cause
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| cause.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "unknown panic".into());
            hooks::on_crash(&name, &what)
        }
    };
    if let Some(value) = output {
        println!("{value}");
    }
}
