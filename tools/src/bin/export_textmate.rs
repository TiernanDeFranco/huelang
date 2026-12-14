use clap::Parser;
use serde_json::{Value, json};
use std::{error::Error, fs, path::PathBuf};

#[derive(Parser)]
#[command(about = "Export the Hue TextMate grammar as an XML property list")]
struct Args {
    output: PathBuf,
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn plist(value: &Value, level: usize, out: &mut String) -> Result<(), &'static str> {
    let pad = "\t".repeat(level);
    match value {
        Value::String(value) => out.push_str(&format!("{pad}<string>{}</string>\n", escape(value))),
        Value::Bool(value) => out.push_str(&format!("{pad}<{} />\n", value)),
        Value::Number(value) => {
            let tag = if value.is_i64() || value.is_u64() {
                "integer"
            } else {
                "real"
            };
            out.push_str(&format!("{pad}<{tag}>{value}</{tag}>\n"));
        }
        Value::Array(values) => {
            out.push_str(&format!("{pad}<array>\n"));
            for item in values {
                plist(item, level + 1, out)?;
            }
            out.push_str(&format!("{pad}</array>\n"));
        }
        Value::Object(entries) => {
            out.push_str(&format!("{pad}<dict>\n"));
            for (key, value) in entries {
                out.push_str(&format!("{pad}\t<key>{}</key>\n", escape(key)));
                plist(value, level + 1, out)?;
            }
            out.push_str(&format!("{pad}</dict>\n"));
        }
        Value::Null => return Err("null is not a TextMate property-list value"),
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse();
    let grammar = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../editors/hue/syntaxes/hue.tmLanguage.json");
    let mut grammar: Value = serde_json::from_str(&fs::read_to_string(grammar)?)?;
    let fields = grammar.as_object_mut().ok_or("expected a grammar object")?;
    fields.remove("$schema");
    fields.insert("name".into(), json!("Hue"));
    // UUID v5 of "source.hue" in the URL namespace; preserve the exported grammar identity.
    fields.insert("uuid".into(), json!("4cafb104-5d4c-5acf-a0b4-9e21cbb46512"));
    let mut xml = String::from(concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n",
        "<plist version=\"1.0\">\n",
    ));
    plist(&grammar, 0, &mut xml)?;
    xml.push_str("</plist>\n");
    fs::write(args.output, xml)?;
    Ok(())
}
