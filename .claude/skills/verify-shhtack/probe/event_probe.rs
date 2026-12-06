use std::io::Read;

fn main() {
    let mut raw = String::new();
    let why = match std::io::stdin().read_to_string(&mut raw) {
        Err(e) => format!("stdin is not UTF-8: {e}"),
        Ok(_) => match serde_json::from_str::<serde_json::Value>(&raw) {
            Ok(_) => {
                println!("read");
                return;
            }
            Err(e) => e.to_string(),
        },
    };
    println!("{why}");
}
