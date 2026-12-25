//! Translates TGSI files next to themselves (`a.tgsi` -> `a.vert`, `a.frag`...), for glslangValidator.
use std::path::Path;

fn main() {
    let mut failed = 0;
    for file in std::env::args().skip(1) {
        let result = std::fs::read_to_string(&file).map_err(|e| e.to_string()).and_then(|text| {
            let shader = tgsi::parse(&text).map_err(|e| e.to_string())?;
            let glsl = tgsi::translate(&shader, &tgsi::ShaderCfg::default(), &tgsi::ShaderKey::default())
                .map_err(|e| e.to_string())?;
            let ext = match shader.stage() {
                tgsi::Stage::Vertex => "vert",
                tgsi::Stage::Fragment => "frag",
                tgsi::Stage::Geometry => "geom",
                tgsi::Stage::TessCtrl => "tesc",
                tgsi::Stage::TessEval => "tese",
                tgsi::Stage::Compute => "comp",
            };
            std::fs::write(Path::new(&file).with_extension(ext), glsl.source).map_err(|e| e.to_string())
        });
        if let Err(e) = result {
            eprintln!("{file}: {e}");
            failed += 1;
        }
    }
    std::process::exit(failed.min(1));
}
