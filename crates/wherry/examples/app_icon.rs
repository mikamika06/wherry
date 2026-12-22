use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().expect("usage: app_icon OUT_DIR SIZE..."));
    std::fs::create_dir_all(&out).expect("create output dir");
    for size in args {
        let n: u32 = size.parse().expect("size must be a number");
        let rgba = wherry_app::icons::app_icon_rgba(n);
        std::fs::write(out.join(format!("{n}.rgba")), rgba).expect("write rgba");
    }
}
