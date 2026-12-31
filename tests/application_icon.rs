use serde_json::Value;
use std::{env, fs, path::PathBuf, process::Command, sync::atomic::{AtomicUsize, Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("hue-app-icon-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let f = Self(dir);
        f.source("#[icon(\"icon.png\")] fn main() -> i32 { 42 }");
        f.png(16, 16, [12, 34, 56, 255]);
        f
    }
    fn source(&self, text: &str) {
        fs::write(self.0.join("main.hue"), text).unwrap();
    }
    fn png(&self, w: u32, h: u32, rgba: [u8; 4]) {
        let file = fs::File::create(self.0.join("icon.png")).unwrap();
        let mut encoder = png::Encoder::new(file, w, h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&rgba.repeat((w*h) as usize)).unwrap();
        writer.finish().unwrap();
    }
    fn run(&self, cli: &std::path::Path, args: &[&str]) -> Value {
        let output=Command::new(cli).current_dir(&self.0).args(args).arg("--json").output().unwrap();
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stderr)))
    }
    fn check(&self) -> Value {
        self.run(std::path::Path::new(env!("CARGO_BIN_EXE_hue")), &["check", "main.hue"])
    }
}
impl Drop for Fixture {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

#[test]
fn icon_directive_checks_content_and_path_on_every_read() {
    let fixture=Fixture::new();
    let first=fixture.check();
    assert_eq!(first["ok"], true, "{first:#}");
    let icon=&first["configuration"]["application_icon"];
    assert_eq!(icon["width"], 16);
    assert_eq!(icon["sha256"].as_str().unwrap().len(), 64);
    fixture.png(16, 16, [99, 12, 34, 128]);
    let second=fixture.check();
    assert_eq!(second["ok"], true, "{second:#}");
    assert_ne!(second["configuration"]["application_icon"]["sha256"],icon["sha256"]);
    fixture.png(16, 8, [12, 34, 56, 255]);
    assert_eq!(fixture.check()["ok"], false);
    fixture.png(16, 16, [12, 34, 56, 255]);
    for source in [
        "#[icon(\"../outside.png\")] fn main() {}",
        "#[icon(\"missing.png\")] fn main() {}",
        "#[icon(\"icon.png\")] #[icon(\"icon.png\")] fn main() {}",
        "#icon[\"icon.png\"] fn main() {}",
        "fn main() { #[icon(\"icon.png\")]; }",
        "#[target(freestanding)] #[icon(\"icon.png\")] fn main() {}",
    ] {
        fixture.source(source);
        let rejected=fixture.check();
        assert_eq!(rejected["ok"], false, "{source}: {rejected:#}");
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn pe_images(bytes: &[u8]) -> Vec<Vec<u8>> {
    fn r16(b:&[u8],p:usize)->u16{u16::from_le_bytes(b[p..p+2].try_into().unwrap())}
    fn r32(b:&[u8],p:usize)->u32{u32::from_le_bytes(b[p..p+4].try_into().unwrap())}
    let pe=r32(bytes,60) as usize;
    assert_eq!(&bytes[pe..pe+4],b"PE\0\0");
    let optional=pe+24;
    assert_eq!(r16(bytes,optional),0x20b);
    let rva=r32(bytes,optional+112+16);
    let section_table=optional+r16(bytes,pe+20) as usize;
    let position=|v:u32|{
        (0..r16(bytes,pe+6) as usize).find_map(|i|{
            let s=section_table+40*i;
            let va=r32(bytes,s+12);
            let len=r32(bytes,s+8).max(r32(bytes,s+16));
            (va<=v && v<va+len).then(|| (v-va+r32(bytes,s+20)) as usize)
        }).unwrap()
    };
    let base=position(rva);
    let dir=|offset:u32|{
        let p=base+(offset&0x7fff_ffff) as usize;
        (0..r16(bytes,p+14) as usize).map(|i| (r32(bytes,p+16+8*i),r32(bytes,p+20+8*i))).collect::<std::collections::BTreeMap<_,_>>()
    };
    let leaf=|offset:u32|{
        let language=dir(offset);
        assert_eq!(language.keys().copied().collect::<Vec<_>>(),[0x409]);
        let d=base+language[&0x409] as usize;
        let p=position(r32(bytes,d));
        bytes[p..p+r32(bytes,d+4) as usize].to_vec()
    };
    let root=dir(0);
    assert_eq!(root.keys().copied().collect::<Vec<_>>(),[3,14]);
    let images=dir(root[&3]);
    let group=leaf(dir(root[&14])[&1]);
    assert_eq!(r16(&group,2),1);
    assert_eq!(r16(&group,4),7);
    [16u32,24,32,48,64,128,256].into_iter().enumerate().map(|(i,s)|{
        let at=6+14*i;
        assert_eq!(group[at],s as u8);
        assert_eq!(group[at+1],s as u8);
        let id=r16(&group,at+12) as u32;
        assert_eq!(id,i as u32+1);
        let image=leaf(images[&id]);
        assert_eq!(image.len(),r32(&group,at+8) as usize);
        if s==256 { assert_eq!(&image[..8],b"\x89PNG\r\n\x1a\n"); }
        else {
            assert_eq!(r32(&image,0),40);
            assert_eq!(r32(&image,4),s);
            assert_eq!(r32(&image,8),s*2);
            assert_eq!(r16(&image,14),32);
        }
        image
    }).collect()
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
#[ignore = "requires packaged candidate CLI via HUE_TEST_PORTABLE_CLI"]
fn windows_icon_native_backends_and_warm_rebuild() {
    let fixture=Fixture::new();
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged candidate CLI"));
    for backend in ["c","cranelift"] {
        fixture.png(16,16,[12,34,56,255]);
        let args=["build","main.hue","--out","app.exe","--backend",backend];
        let first=fixture.run(&cli,&args);
        assert_eq!(first["ok"],true,"{first:#}");
        let exe=fixture.0.join("app.exe");
        let images=pe_images(&fs::read(&exe).unwrap());
        assert_eq!(&images[0][40..44], &[56,34,12,255]);
        assert_eq!(Command::new(&exe).status().unwrap().code(),Some(42));
        fixture.png(16,16,[16,17,18,127]);
        let second=fixture.run(&cli,&args);
        assert_eq!(second["ok"],true,"{second:#}");
        let changed=pe_images(&fs::read(&exe).unwrap());
        assert_eq!(&changed[0][40..44], &[18,17,16,127]);
        assert_ne!(images[6],changed[6]);
        assert_eq!(Command::new(&exe).status().unwrap().code(),Some(42));
    }
}
