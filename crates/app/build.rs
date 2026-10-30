use image::{
    ExtendedColorType,
    codecs::ico::{IcoEncoder, IcoFrame},
};
use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets/logo/app.svg");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let tree = resvg::usvg::Tree::from_data(
        include_bytes!("assets/logo/app.svg"),
        &resvg::usvg::Options::default(),
    )
    .expect("app logo");
    let mut frames = Vec::new();
    for side in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
        let mut pixmap = resvg::tiny_skia::Pixmap::new(side, side).expect("icon pixmap");
        let scale = side as f32 / tree.size().width();
        resvg::render(
            &tree,
            resvg::tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );
        let rgba = pixmap
            .pixels()
            .iter()
            .flat_map(|p| {
                let p = p.demultiply();
                [p.red(), p.green(), p.blue(), p.alpha()]
            })
            .collect::<Vec<_>>();
        frames.push(
            IcoFrame::as_png(&rgba, side, side, ExtendedColorType::Rgba8)
                .expect("encode icon frame"),
        );
    }
    let path = out.join("app.ico");
    IcoEncoder::new(fs::File::create(&path).expect("create app icon"))
        .encode_images(&frames)
        .expect("encode app icon");
    winres::compile("gpui-box", "gpui-box", Some(&path));
}
