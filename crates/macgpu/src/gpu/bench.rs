//! Times the graphics card's compiler with the pipelines of a folder of notes: `SHARPNESSVM_NOTES=<folder>`.
use super::*;

#[test]
#[ignore = "needs a folder of notes"]
fn pipelines() {
    let folder = std::path::PathBuf::from(std::env::var("SHARPNESSVM_NOTES").unwrap());
    let vk = Vk::new().unwrap();
    let read = |prefix: &str| -> Vec<Vec<u8>> {
        let files = std::fs::read_dir(&folder).unwrap().map(|f| f.unwrap());
        files.filter(|f| f.file_name().to_string_lossy().starts_with(prefix)).map(|f| std::fs::read(f.path()).unwrap()).collect()
    };
    let shaders: Vec<_> = read("shader-").iter().map(|c| air::Shader::read(c).unwrap()).collect();
    let variant = Variant { topology: v::PrimitiveTopology::TRIANGLE_LIST, pixels: [0; 2], threadgroup: [8, 8, 1] };
    let states: Vec<_> = read("state14-").iter().map(|s| Render::read(s)).collect();
    let links = |p: &[air::interface::Place]| p.iter().filter(|p| !p.link.is_empty()).map(|p| p.link.clone()).collect::<HashSet<_>>();
    // The notes do not say which functions go together: the ones that hand over what the other wants.
    for f in shaders.iter().filter(|s| s.stage() == air::Stage::Fragment) {
        let wants = links(&f.interface.inputs);
        let vertices = shaders.iter().filter(|s| s.stage() == air::Stage::Vertex);
        let Some(a) = vertices.max_by_key(|s| links(&s.interface.outputs).intersection(&wants).count()) else { continue };
        let start = std::time::Instant::now();
        let made = states.iter().find_map(|s| state::render(&vk, s, a, Some(f), &variant).ok());
        println!("{:>9} ms  {} + {}: {}", start.elapsed().as_millis(), a.name, f.name, if made.is_some() { "made" } else { "FAILED" });
    }
}
