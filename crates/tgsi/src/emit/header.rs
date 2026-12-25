//! Global declarations: inputs, outputs, uniforms and temporaries.
//!
//! Ported from virglrenderer (src/vrend/vrend_shader.c), Copyright (C) 2014, 2015 Red Hat Inc., MIT licence.

use super::*;

const VERTEX_BLOCK_FIELDS: &str = "vec4 gl_Position;";

/// `PIPE_PRIM_*` as a geometry shader input: layout name and vertices.
fn input_primitive(prim: u32) -> Option<(&'static str, u32)> {
    Some(match prim {
        0 => ("points", 1),
        1 => ("lines", 2),
        4 => ("triangles", 3),
        10 => ("lines_adjacency", 4),
        12 => ("triangles_adjacency", 6),
        _ => return None,
    })
}

fn distances(clip: u32, cull: u32, qualifier: &str) -> String {
    let mut s = String::new();
    for (name, n) in [("Clip", clip), ("Cull", cull)] {
        if n > 0 {
            let _ = write!(s, "{qualifier}float gl_{name}Distance[{n}]; ");
        }
    }
    s
}

impl Ctx<'_> {
    pub(super) fn version_and_extensions(&self) -> String {
        let mut s = String::from("#version 450 core\n");
        for (_, name) in req::TABLE.iter().filter(|(bit, _)| self.req & bit != 0) {
            let _ = writeln!(s, "#extension GL_{name} : enable");
        }
        s
    }

    pub(super) fn emit_ios(&mut self) -> Res<()> {
        match self.stage {
            Stage::Vertex => self.vertex_ios(),
            Stage::Fragment => self.fragment_ios(),
            Stage::Geometry => self.geometry_ios()?,
            Stage::TessCtrl => self.tess_ctrl_ios()?,
            Stage::TessEval => self.tess_eval_ios(),
            Stage::Compute => {
                let [x, y, z] = self.cs_block;
                hdr!(self, "layout(local_size_x = {x}, local_size_y = {y}, local_size_z = {z}) in;");
                if self.has_memory {
                    let ty = if self.integer_memory { "int" } else { "uint" };
                    hdr!(self, "shared {ty} values[{}];", self.local_mem.div_ceil(4).max(1));
                }
            }
        }
        if !matches!(self.stage, Stage::Fragment | Stage::Compute) {
            self.missing_outputs();
            self.stream_outputs();
        }
        self.globals();
        self.uniforms()
    }

    /// `emit_ios_generic`: declares an input or output, unless it lives in another one's array.
    fn declare(&mut self, io: &Io, qualifiers: &str, inout: &str, vertices: &str) {
        if io.builtin {
            let whole = matches!(io.name, Semantic::Position | Semantic::PSize) && !io.gl_block;
            if inout == "out" && whole && (io.invariant || io.precise) {
                hdr!(self, "{} {};", if io.invariant { "invariant" } else { "precise" }, io.glsl);
            }
            return;
        }
        let masks = match io.name {
            Semantic::Generic => Some(&mut self.generic),
            Semantic::TexCoord => Some(&mut self.texcoord),
            _ => None,
        };
        if let Some(m) = masks {
            *(if inout == "in" { &mut m.inputs } else { &mut m.outputs }) |= io.declared_mask();
        }
        if io.name == Semantic::Patch && inout == "out" {
            self.patches_emitted |= io.declared_mask();
        }
        if io.parent.is_some() {
            return;
        }
        // Since GLSL 4.20 only outputs are invariant.
        let invariant = if io.invariant && inout != "in" { "invariant " } else { "" };
        let precise = if io.precise { "precise " } else { "" };
        let size = if io.size > 1 { format!("[{}]", io.size) } else { String::new() };
        hdr!(self, "{precise}{invariant}{qualifiers}{inout} {} {}{vertices}{size};", io.ty.vec(4), io.glsl);
    }

    fn declare_all(&mut self, ios: Vec<Io>, mut f: impl FnMut(&mut Self, &Io)) -> Vec<Io> {
        for io in &ios {
            f(self, io);
        }
        ios
    }

    fn vertex_ios(&mut self) {
        let ios = std::mem::take(&mut self.inputs);
        self.inputs = self.declare_all(ios, |c, io| {
            c.declare(io, &format!("layout(location = {}) ", io.first), "in", "");
        });
        self.vertex_outputs();
        for i in bits(self.key.vs.fog_fixup_mask) {
            hdr!(self, "out vec4 vso_f{i};");
        }
    }

    /// Outputs of the stages that produce single vertices.
    fn vertex_outputs(&mut self) {
        let geometry = self.stage == Stage::Geometry;
        let ios = std::mem::take(&mut self.outputs);
        self.outputs = self.declare_all(ios, |c, io| {
            if io.name == Semantic::ClipVertex && c.is_last_vertex_stage {
                return; // written to `clipv_tmp`
            }
            let stream =
                if geometry && io.stream > 0 { format!("layout(stream = {}) ", io.stream) } else { String::new() };
            c.declare(io, &stream, "out", "");
        });
        for (missing, _) in self.missing_colors() {
            hdr!(self, "out vec4 {missing};");
        }
        if self.has_clipvertex && self.is_last_vertex_stage {
            hdr!(self, "{}vec4 clipv_tmp;", if self.clipvertex_so { "out " } else { "" });
        }
        self.clip_outputs("");
    }

    fn clip_outputs(&mut self, instance: &str) {
        let (clip, cull) = self.out_clip_cull();
        if self.num_out_clip_dist > 0 {
            hdr!(self, "vec4 clip_dist_temp[2];");
        }
        if self.is_last_vertex_stage {
            let clip = if self.has_user_clip_planes() { NUM_CLIP_PLANES } else { clip };
            if clip + cull > 0 {
                hdr!(self, "{}", distances(clip, cull, "out "));
            }
        } else if self.key.use_pervertex_in {
            let psize = if self.has_psize_out { "float gl_PointSize; " } else { "" };
            hdr!(
                self,
                "out gl_PerVertex {{ {VERTEX_BLOCK_FIELDS} {psize}{}}}{instance};",
                distances(clip, cull, "")
            );
        }
    }

    /// `emit_ios_per_vertex_in`: sizes of the previous stage's clip distances.
    fn clip_inputs(&mut self) {
        if self.num_in_clip_dist == 0 {
            return;
        }
        let (clip, cull) = self.in_clip_cull();
        self.has_pervertex = true;
        let psize = if self.has_psize_in { "float gl_PointSize; " } else { "" };
        hdr!(self, "in gl_PerVertex {{ {VERTEX_BLOCK_FIELDS} {psize}{}}} gl_in[];", distances(clip, cull, ""));
    }

    fn in_clip_cull(&self) -> (u32, u32) {
        match (self.key.num_in_clip as u32, self.key.num_in_cull as u32) {
            (0, 0) => (self.num_in_clip_dist, 0),
            (clip, cull) => (clip.min(8), cull.min(8)),
        }
    }

    fn fragment_ios(&mut self) {
        let upper_left = self.fs_lower_left_origin == self.key.fs.lower_left_origin;
        let conventions: Vec<&str> = [
            upper_left.then_some("origin_upper_left"),
            self.fs_integer_center.then_some("pixel_center_integer"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !conventions.is_empty() {
            hdr!(self, "layout({}) in vec4 gl_FragCoord;", conventions.join(", "));
        }
        if self.early_depth_stencil {
            hdr!(self, "layout(early_fragment_tests) in;");
        }
        if self.req & req::POST_DEPTH_COVERAGE != 0 {
            hdr!(self, "layout(post_depth_coverage) in;");
        }

        let ios = std::mem::take(&mut self.inputs);
        self.inputs = self.declare_all(ios, |c, io| {
            let mode = match io.interpolate {
                Interpolate::Constant => "flat ",
                Interpolate::Linear => "noperspective ",
                Interpolate::Color if c.key.flatshade => "flat ",
                Interpolate::Perspective | Interpolate::Color => "",
            };
            let at = match io.location {
                InterpLoc::Center => "",
                InterpLoc::Centroid => "centroid ",
                InterpLoc::Sample => "sample ",
            };
            c.declare(io, &format!("{mode}{at}"), "in", "");
        });
        for i in bits(self.color_in_mask) {
            hdr!(self, "vec4 realcolor{i};");
        }

        const BLEND: [&str; 15] = [
            "multiply",
            "screen",
            "overlay",
            "darken",
            "lighten",
            "colordodge",
            "colorburn",
            "hardlight",
            "softlight",
            "difference",
            "exclusion",
            "hsl_hue",
            "hsl_saturation",
            "hsl_color",
            "hsl_luminosity",
        ];
        for i in bits(self.blend_equation_advanced).filter(|i| (1..=15).contains(i)) {
            hdr!(self, "layout(blend_support_{}) out;", BLEND[i as usize - 1]);
        }
        let ios = std::mem::take(&mut self.outputs);
        self.outputs = self.declare_all(ios, |c, io| {
            c.declare(io, "", if io.fbfetch { "inout" } else { "out" }, "");
        });
        if self.write_all_cbufs {
            let color = |i| self.outputs.iter().find(|o| o.name == Semantic::Color && o.sid == i);
            if let Some(ty) = color(0).map(|o| o.ty.vec(4)) {
                for i in (1..self.cfg.max_draw_buffers.min(8)).filter(|&i| color(i).is_none()) {
                    let _ = writeln!(self.hdr, "out {ty} fsout_c{i};");
                }
            }
        }
        if let layout @ 1..=4 = self.fs_depth_layout {
            let name = ["any", "greater", "less", "unchanged"][layout as usize - 1];
            hdr!(self, "layout(depth_{name}) out float gl_FragDepth;");
        }
        if self.num_in_clip_dist > 0 {
            let (clip, cull) = self.in_clip_cull();
            hdr!(self, "{}", distances(clip, cull, "in "));
            if self.fs_uses_clipdist {
                hdr!(self, "vec4 clip_dist_temp[2];");
            }
        }
    }

    fn geometry_ios(&mut self) -> Res<()> {
        let Some((name, vertices)) = input_primitive(self.gs_in_prim) else {
            return fail("bad geometry shader input primitive");
        };
        let output = match self.gs_out_prim {
            0 => "points",
            3 => "line_strip",
            5 => "triangle_strip",
            _ => return fail("bad geometry shader output primitive"),
        };
        let invocations =
            if self.gs_invocations > 1 { format!(", invocations = {}", self.gs_invocations) } else { String::new() };
        hdr!(self, "layout({name}{invocations}) in;");
        hdr!(self, "layout({output}, max_vertices = {}) out;", self.gs_max_vertices);
        let vertices = format!("[{vertices}]");
        let ios = std::mem::take(&mut self.inputs);
        self.inputs = self.declare_all(ios, |c, io| c.declare(io, "", "in", &vertices));
        self.clip_inputs();
        self.vertex_outputs();
        Ok(())
    }

    fn tess_ctrl_ios(&mut self) -> Res<()> {
        if !(1..=32).contains(&self.tcs_vertices_out) {
            return fail("bad output patch size");
        }
        hdr!(self, "layout(vertices = {}) out;", self.tcs_vertices_out);
        let ios = std::mem::take(&mut self.inputs);
        self.inputs = self.declare_all(ios, |c, io| c.declare(io, "", "in", "[]"));
        self.clip_inputs();
        let ios = std::mem::take(&mut self.outputs);
        self.outputs = self.declare_all(ios, |c, io| match io.name {
            Semantic::Patch => c.declare(io, "patch ", "out", ""),
            _ => c.declare(io, "", "out", "[]"),
        });
        self.clip_outputs(" gl_out[]");
        Ok(())
    }

    fn tess_eval_ios(&mut self) {
        let prim = match self.tes_prim {
            1 => "isolines",
            7 => "quads",
            _ => "triangles",
        };
        let spacing = match self.tes_spacing {
            0 => "fractional_odd_spacing",
            1 => "fractional_even_spacing",
            _ => "equal_spacing",
        };
        let order = if self.tes_cw { "cw" } else { "ccw" };
        let points = if self.tes_point_mode { ", point_mode" } else { "" };
        hdr!(self, "layout({prim}, {spacing}, {order}{points}) in;");
        let ios = std::mem::take(&mut self.inputs);
        self.inputs = self.declare_all(ios, |c, io| match io.name {
            Semantic::Patch => c.declare(io, "patch ", "in", ""),
            _ => c.declare(io, "", "in", "[]"),
        });
        self.clip_inputs();
        self.vertex_outputs();
    }

    /// `emit_match_interfaces`: varyings the next stage reads and this one does not write.
    fn missing_outputs(&mut self) {
        let p = self.output_prefix();
        let vertices = if self.stage == Stage::TessCtrl { "[]" } else { "" };
        for (letter, mask) in [
            ('g', self.key.out_generic_expected_mask & !self.generic.outputs),
            ('t', self.key.out_texcoord_expected_mask & !self.texcoord.outputs),
        ] {
            for i in (0..64).filter(|i| mask >> i & 1 != 0) {
                hdr!(self, "out vec4 {p}_{letter}{i}{vertices};");
            }
        }
    }

    /// `emit_ios_streamout`
    fn stream_outputs(&mut self) {
        let so = self.so;
        for (i, o) in so.outputs.iter().enumerate().filter(|&(i, _)| self.so_write[i]) {
            let ty = Base::F.vec(o.num_components as usize);
            if o.stream > 0 && self.stage == Stage::Geometry {
                hdr!(self, "layout(stream = {}) out {ty} tfout{i};", o.stream);
            } else {
                hdr!(self, "out {ty} tfout{i};");
            }
        }
    }

    fn globals(&mut self) {
        for t in &self.temps {
            let precise = if t.precise { "precise " } else { "" };
            let size = if t.array { format!("[{}]", t.last - t.first + 1) } else { String::new() };
            hdr!(self, "{precise}vec4 temp{}{size};", t.first);
        }
        for i in 0..self.num_address {
            hdr!(self, "int addr{i};");
        }
        if self.dummy_value {
            hdr!(self, "vec4 dummy_value = vec4(0.0);");
        }
        if self.mul_utemp {
            hdr!(self, "uvec4 umul_temp, mul_utemp;");
        }
        if self.mul_itemp {
            hdr!(self, "ivec4 imul_temp, mul_itemp;");
        }
        if self.ssbo_used != 0 || self.has_memory {
            hdr!(self, "uint ssbo_addr_temp;");
        }
        if self.fp64 {
            hdr!(self, "dvec2 fp64_dst[1], fp64_src[4];");
        }
    }

    /// `emit_ios_common`
    fn uniforms(&mut self) -> Res<()> {
        let p = self.stage.prefix();
        if self.num_consts > 0 {
            hdr!(self, "uniform uvec4 {p}const0[{}];", self.num_consts);
        }
        if self.dim_indirect_files & File::Const.bit() != 0 && self.ubo_used != 0 {
            // Indexed from buffer 1.
            let count = 31 - self.ubo_used.leading_zeros();
            let size = self.ubo_sizes.iter().max().copied().unwrap_or(1);
            hdr!(self, "layout(std140) uniform {p}ubo {{ vec4 ubocontents[{size}]; }} {p}uboarr[{count}];");
        } else {
            for i in bits(self.ubo_used) {
                let size = self.ubo_sizes[i as usize];
                hdr!(self, "layout(std140) uniform {p}ubo{i} {{ vec4 {p}ubo{i}contents[{size}]; }};");
            }
        }

        for a in groups(self.samplers_used, &self.sampler_arrays) {
            self.sampler_decl(a)?;
        }
        for a in groups(self.images_used, &self.image_arrays) {
            self.image_decl(a)?;
        }

        for a in &self.atomics {
            let size = if a.size > 1 { format!("[{}]", a.size) } else { String::new() };
            let (buffer, offset) = (a.buffer, u64::from(a.offset) * 4);
            hdr!(self, "layout(binding = {buffer}, offset = {offset}) uniform atomic_uint ac{buffer}_{offset}{size};");
        }

        let indirect = self.is_indirect(File::Buffer);
        let mut left = self.ssbo_used;
        while left != 0 {
            let i = left.trailing_zeros();
            let (_, count) = if indirect { self.ssbo_range(i) } else { (i, 1) };
            let mask = (i..i + count).fold(0, |m, k| m | bit32(k));
            left &= !mask;
            let binding = self.ssbo_binding(i);
            let coherent = if self.ssbo_coherent & mask != 0 { "coherent " } else { "" };
            let ty = if self.ssbo_base(i) == Base::I { "int" } else { "uint" };
            let instance = if indirect { format!(" {p}ssboarr{i}[{count}]") } else { String::new() };
            hdr!(
                self,
                "layout(binding = {binding}, std430) {coherent}buffer {p}ssbo{i} {{ {ty} {p}ssbocontents{i}[]; }}{instance};"
            );
        }
        Ok(())
    }

    fn sampler_decl(&mut self, a: ResArray) -> Res<()> {
        let p = self.stage.prefix();
        let n = a.first;
        let s = self.samplers[n as usize];
        let tex = match s.tex {
            Tex::Rect if self.is_rect_as_2d(n) => Tex::T2D,
            Tex::ShadowRect if self.is_rect_as_2d(n) => Tex::Shadow2D,
            t => t,
        };
        let Some(ty) = tex.glsl() else { return fail(format!("sampler {n} has no type")) };
        let letter = if tex.is_shadow() { "" } else { Base::from(s.ret).letter() };
        let size = if a.size > 0 { format!("[{}]", a.size) } else { String::new() };
        hdr!(self, "uniform {letter}sampler{ty} {p}samp{n}{size};");
        if tex.is_shadow() {
            hdr!(self, "uniform vec4 {p}shadmask{n}, {p}shadadd{n};");
            self.shadow_samp_mask |= bit32(n);
        }
        Ok(())
    }

    fn image_decl(&mut self, a: ResArray) -> Res<()> {
        let p = self.stage.prefix();
        let n = a.first;
        let Image { decl, .. } = self.images[n as usize];
        let coherent = (n..n + a.size.max(1)).any(|i| self.images[i as usize].coherent);
        let Some(ty) = decl.tex.glsl() else { return fail(format!("image {n} has no type")) };
        let letter = Base::from(decl.format.ret).letter();
        // Reads need a format; without one GL only allows writes.
        let access = match (decl.writable, decl.format.glsl) {
            (false, Some(f)) => format!("layout({f}) readonly "),
            (false, None) => "layout(rgba32f) readonly ".into(),
            (true, Some(f)) => format!("layout({f}) "),
            (true, None) => "writeonly ".into(),
        };
        let coherent = if coherent { "coherent " } else { "" };
        let size = if a.size > 0 { format!("[{}]", a.size) } else { String::new() };
        hdr!(self, "{access}{coherent}uniform {letter}image{ty} {p}img{n}{size};");
        Ok(())
    }
}

/// The arrays, and the used registers outside of them with size 0.
fn groups(used: u32, arrays: &[ResArray]) -> Vec<ResArray> {
    let single = bits(used)
        .filter(|&i| find_array(arrays, i as i32).is_none())
        .map(|first| ResArray { first, size: 0 });
    arrays.iter().copied().chain(single).collect()
}
