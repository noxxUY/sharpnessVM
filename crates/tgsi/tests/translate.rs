//! Shaders captured from Mesa's virgl driver. That the GLSL compiles is checked with piglit, see docs/gpu.md.

use tgsi::*;

const SHADERS: [(&str, Stage); 8] = [
    (include_str!("shaders/vert.tgsi"), Stage::Vertex),
    (include_str!("shaders/varying.tgsi"), Stage::Vertex),
    (include_str!("shaders/image.tgsi"), Stage::Fragment),
    (include_str!("shaders/shadow.tgsi"), Stage::Fragment),
    (include_str!("shaders/geom.tgsi"), Stage::Geometry),
    (include_str!("shaders/tesc.tgsi"), Stage::TessCtrl),
    (include_str!("shaders/tese.tgsi"), Stage::TessEval),
    (include_str!("shaders/comp.tgsi"), Stage::Compute),
];

fn glsl(text: &str, key: &ShaderKey) -> Glsl {
    translate(&parse(text).unwrap(), &ShaderCfg::default(), key).unwrap()
}

#[test]
fn captured_shaders_translate() {
    for (text, stage) in SHADERS {
        let shader = parse(text).unwrap();
        assert_eq!(shader.stage(), stage);
        let g = translate(&shader, &ShaderCfg::default(), &ShaderKey::default()).unwrap();
        assert!(g.source.starts_with("#version 450 core\n"));
        assert_eq!(g.source.matches('{').count(), g.source.matches('}').count());
        assert_eq!(g.source, translate(&shader, &ShaderCfg::default(), &ShaderKey::default()).unwrap().source);
    }
}

#[test]
fn shadow_samplers_get_swizzle_uniforms() {
    let g = glsl(SHADERS[3].0, &ShaderKey::default());
    assert_eq!(g.samplers.len(), 1);
    assert_eq!(g.samplers[0].name, "fssamp0");
    assert_eq!(g.samplers[0].shadow_mask.as_deref(), Some("fsshadmask0"));
    assert!(g.source.contains("uniform sampler2DShadow fssamp0;"));
}

#[test]
fn key_changes_the_fragment_epilogue() {
    let text = "FRAG\nDCL OUT[0], COLOR\nIMM[0] FLT32 { 0.5000, 0.0000, 0.0000, 1.0000}\n  0: MOV OUT[0], IMM[0]\n  1: END\n";
    let plain = glsl(text, &ShaderKey::default());
    assert!(!plain.uses_virgl_block && !plain.source.contains("discard"));
    let key = ShaderKey { add_alpha_test: true, alpha_test: 4, pstipple_enabled: true, ..Default::default() };
    let g = glsl(text, &key);
    assert!(g.uses_virgl_block);
    assert!(g.source.contains("if (!(fsout_c0.w > alpha_ref_val)) discard;"));
    assert!(g.source.contains("stipple_pattern["));
}

#[test]
fn unwritten_varyings_are_declared_for_the_next_stage() {
    let key = ShaderKey { out_generic_expected_mask: 1 << 9, ..Default::default() };
    assert!(glsl(SHADERS[0].0, &key).source.contains("out vec4 vso_g9;"));
}

#[test]
fn stream_output_copies_partial_captures() {
    let text = "VERT\nDCL IN[0]\nDCL OUT[0], POSITION\nDCL OUT[1], GENERIC[0]\n  0: MOV OUT[0], IN[0]\n  1: MOV OUT[1], IN[0]\n  2: END\n";
    let out = |register_index, start_component, num_components| StreamOutput {
        register_index,
        start_component,
        num_components,
        ..Default::default()
    };
    let so = |outputs| StreamOutputInfo { stride: [8, 0, 0, 0], outputs };
    let shader = parse(text).unwrap().with_stream_output(so(vec![out(1, 0, 4), out(0, 0, 4), out(1, 1, 2)])).unwrap();
    let g = translate(&shader, &ShaderCfg::default(), &ShaderKey::default()).unwrap();
    let names: Vec<_> = g.shader_info.so_names.iter().map(|n| n.as_deref().unwrap()).collect();
    assert_eq!(names, ["vso_g0", "tfout1", "tfout2"]);
    assert!(g.source.contains("out vec2 tfout2;"));
    assert!(g.source.contains("tfout2 = vso_g0.yz;"), "{}", g.source);
    for bad in [out(1, 3, 2), out(1, 0, 0), out(1, u32::MAX, 4), out(1, 0, u32::MAX)] {
        assert!(parse(text).unwrap().with_stream_output(so(vec![bad])).is_err());
    }
}

/// Damaged shaders have to be refused or translated, never crash the host or take forever.
#[test]
fn hostile_shaders_do_not_panic() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut rnd = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let numbers = ["-1", "0", "31", "32", "63", "64", "127", "2147483647", "-2147483648", "4294967295", "99999999999"];
    let words: Vec<&str> = SHADERS.iter().flat_map(|s| s.0.split_inclusive([' ', ',', '[', ']', '.', '\n'])).collect();
    let mut accepted = 0;
    for round in 0..15_000 {
        let mut tokens: Vec<&str> =
            SHADERS[round % SHADERS.len()].0.split_inclusive([' ', ',', '[', ']', '.', '\n']).collect();
        for _ in 0..1 + rnd(3) {
            let at = rnd(tokens.len());
            match rnd(4) {
                0 => tokens[at] = words[rnd(words.len())],
                1 => tokens.insert(at, numbers[rnd(numbers.len())]),
                2 => {
                    tokens.remove(at);
                }
                _ => {
                    // A number for another one: the case that gets furthest.
                    if let Some(k) = (at..tokens.len()).find(|&k| tokens[k].starts_with(|c: char| c.is_ascii_digit())) {
                        tokens[k] = ["-1]", "1]", "7]", "31]", "32]", "64]", "2147483647]", "4294967295]"][rnd(8)];
                    }
                }
            }
        }
        let text = tokens.concat();
        let Ok(shader) = parse(&text) else { continue };
        accepted += 1;
        let key = ShaderKey {
            out_generic_expected_mask: rnd(usize::MAX) as u64,
            in_generic_expected_mask: rnd(usize::MAX) as u64,
            in_patch_expected_mask: rnd(usize::MAX) as u64,
            color_two_side: rnd(2) == 0,
            tes_present: rnd(2) == 0,
            gs_present: rnd(2) == 0,
            require_input_arrays: rnd(2) == 0,
            require_output_arrays: rnd(2) == 0,
            use_pervertex_in: rnd(2) == 0,
            num_in_clip: rnd(256) as u8,
            num_in_cull: rnd(256) as u8,
            in_arrays: vec![IoArray {
                name: Semantic::Generic,
                sid: rnd(70) as u32,
                size: rnd(usize::MAX) as u32,
                array_id: 1,
            }],
            ..Default::default()
        };
        let _ = translate(&shader, &ShaderCfg::default(), &key);
        let _ = passthrough_tcs(&shader, &ShaderCfg::default(), &key, [1.0; 6], 3);
    }
    assert!(accepted > 500, "only {accepted} mutations were valid");
}
