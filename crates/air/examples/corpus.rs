//! corpus <folder of metallibs> <folder for the SPIR-V>: translates each one and says what is missing.
use std::path::Path;

fn main() {
    let mut a = std::env::args().skip(1);
    let (from, to) = (a.next().expect("folder"), a.next().expect("folder"));
    std::fs::create_dir_all(&to).unwrap();
    let (mut good, mut bad) = (0, 0);
    for f in std::fs::read_dir(from).unwrap().map(|f| f.unwrap().path()) {
        if !f.file_name().unwrap().to_string_lossy().starts_with("shader-") {
            continue;
        }
        let r = air::Shader::read(&std::fs::read(&f).unwrap()).and_then(|s| {
            let links = s.interface.inputs.iter().filter(|p| !p.link.is_empty()).map(|p| p.link.clone()).collect();
            let o = air::Options { links, threadgroup: [8, 8, 1], ..Default::default() };
            Ok((s.name.clone(), air::translate(&s, &o).map_err(|e| air::Error(format!("{}: {e}", s.name)))?))
        });
        let stem = f.file_stem().unwrap().to_string_lossy().into_owned();
        match r {
            Ok((name, t)) => {
                good += 1;
                println!("{stem} {name}: {} words, {:?}", t.words.len(), t.buffers);
                let bytes: Vec<u8> = t.words.iter().flat_map(|w| w.to_le_bytes()).collect();
                std::fs::write(Path::new(&to).join(stem + ".spv"), bytes).unwrap();
            }
            Err(e) => {
                bad += 1;
                println!("{stem} FAILED {e}");
            }
        }
    }
    println!("{good} translated, {bad} not");
}
