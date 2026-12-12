use hue::{Session, Settings};
use std::{fs, time::SystemTime};

const MODEL: &str = r#"
pkg struct Payload { pkg number: i32, }
"#;
const PROTOCOL: &str = r#"
use pkg::model::Payload as Result;
pkg trait Pack<T> {
    pkg fn pack(self, input: T) -> Result;
}
"#;
const PROVIDER: &str = r#"
use pkg::model::Payload as Actual;
use pkg::protocol::Pack;
pkg struct Receiver { pkg flag: bool, }
pkg struct Argument { pkg number: i32, }
struct Result { number: i32, }

impl Pack<Argument> for Receiver {
    fn pack(self, input: Argument) -> Actual {
        Actual { number: input.number }
    }
}
"#;

const PROJECT: &str = r#"
fn main() -> i32 {
    let receiver = provider::Receiver { flag: true };
    let saved = receiver.pack(provider::Argument { number: 14 });
    saved.number
}
"#;

#[test]
fn plain_impl_dispatch_keeps_nominal_types_in_their_defining_scopes() {
    let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("hue-trait-types-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("main.hue");
    fs::write(dir.join("model.hue"), MODEL).unwrap();
    fs::write(dir.join("protocol.hue"), PROTOCOL).unwrap();
    let provider = dir.join("provider.hue");
    fs::write(&provider, PROVIDER).unwrap();
    let mut session = Session::default();
    let settings = Settings::default();
    fs::write(&path, PROJECT).unwrap();
    let good = session.check(&path, settings);
    fs::write(
        &provider,
        PROVIDER.replace("-> Actual", "-> Result").replace(
            "Actual { number: input.number }",
            "Result { number: input.number }",
        ),
    )
    .unwrap();
    let bad = session.check(&path, settings);
    fs::remove_dir_all(dir).unwrap();

    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    let packed = good.functions[0].callees[0];
    assert_eq!(
        good.functions[packed].signature.ret.to_string(),
        "pkg::model::Payload"
    );
    assert!(
        bad.diagnostics.iter().any(|error| error.code == "HUE-R009"
            && error
                .message
                .contains("implementation signature does not match")),
        "{:#?}",
        bad.diagnostics
    );
}
