// Reads an event as src/main.rs does (read_to_string, then from_str::<Value>) and prints "read" when the hook gets
// a JSON object, or why it doesn't. prep builds it from a scratch copy of each side's crate.
use std::io::Read;

fn main() {
    let mut raw = String::new();
    let why = match std::io::stdin().read_to_string(&mut raw) {
        Err(e) => format!("stdin is not UTF-8: {e}"),
        Ok(_) => match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(v) if v.is_object() => {
                println!("read");
                return;
            }
            Ok(_) => "not a JSON object".to_string(),
            Err(e) => e.to_string(),
        },
    };
    println!("{why}");
}
