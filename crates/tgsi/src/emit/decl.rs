//! Declarations, properties and the reorganisation of inputs and outputs into arrays.
//!
//! Ported from virglrenderer (src/vrend/vrend_shader.c), Copyright (C) 2014, 2015 Red Hat Inc., MIT licence.

use super::*;
use crate::parse::{Decl, Prop};

const MAX_TEMP: u32 = 32768;
const MAX_ADDRESS: u32 = 64;

/// `(name, features, element type)`; `None` for system values without a GLSL counterpart.
fn sysvalue(name: Semantic) -> Option<(&'static str, u32)> {
    Some(match name {
        Semantic::InstanceId => ("gl_InstanceID", 0),
        Semantic::VertexId => ("gl_VertexID", 0),
        Semantic::HelperInvocation => ("gl_HelperInvocation", 0),
        Semantic::SampleId => ("gl_SampleID", 0),
        Semantic::SamplePos => ("gl_SamplePosition", 0),
        Semantic::InvocationId => ("gl_InvocationID", 0),
        Semantic::VertexIdNoBase => ("(gl_VertexID - gl_BaseVertexARB)", req::SHADER_DRAW_PARAMETERS),
        Semantic::SampleMask => ("gl_SampleMaskIn[0]", 0),
        Semantic::PrimId => ("gl_PrimitiveID", 0),
        Semantic::TessCoord => ("gl_TessCoord", 0),
        Semantic::VerticesIn => ("gl_PatchVerticesIn", 0),
        Semantic::TessOuter => ("gl_TessLevelOuter", 0),
        Semantic::TessInner => ("gl_TessLevelInner", 0),
        Semantic::ThreadId => ("gl_LocalInvocationID", 0),
        Semantic::BlockId => ("gl_WorkGroupID", 0),
        Semantic::GridSize => ("gl_NumWorkGroups", 0),
        Semantic::BaseVertex => ("gl_BaseVertexARB", req::SHADER_DRAW_PARAMETERS),
        Semantic::BaseInstance => ("gl_BaseInstanceARB", req::SHADER_DRAW_PARAMETERS),
        Semantic::DrawId => ("(gl_DrawIDARB + drawid_base)", req::SHADER_DRAW_PARAMETERS),
        _ => return None,
    })
}

fn int_type(signed: u32, unsigned: u32, bit: u32) -> Base {
    if signed & bit32(bit) != 0 {
        Base::I
    } else if unsigned & bit32(bit) != 0 {
        Base::U
    } else {
        Base::F
    }
}

fn check_range(what: &str, last: u32, limit: usize) -> Res<()> {
    if last as usize >= limit {
        return fail(format!("{what} {last} is out of range (limit {limit})"));
    }
    Ok(())
}

/// Suffix that identifies a varying: semantic letter and index, or the register for the rest.
fn varying_suffix(name: Semantic, sid: u32, first: u32) -> String {
    match name {
        Semantic::Fog => format!("_f{sid}"),
        Semantic::Color => format!("_c{sid}"),
        Semantic::BColor => format!("_bc{sid}"),
        Semantic::Generic => format!("_g{sid}"),
        Semantic::TexCoord => format!("_t{sid}"),
        _ => format!("_{first}"),
    }
}

impl Ctx<'_> {
    /// `get_stage_input_name_prefix`: the previous stage's output prefix.
    pub(super) fn input_prefix(&self) -> &'static str {
        match self.stage {
            Stage::Fragment if self.key.gs_present => "gso",
            Stage::Fragment | Stage::Geometry if self.key.tes_present => "teo",
            Stage::TessEval if self.key.tcs_present => "tco",
            Stage::Vertex | Stage::Compute => "in",
            _ => "vso",
        }
    }

    pub(super) fn output_prefix(&self) -> &'static str {
        match self.stage {
            Stage::Fragment => "fsout",
            Stage::Geometry => "gso",
            Stage::Vertex => "vso",
            Stage::TessCtrl => "tco",
            Stage::TessEval => "teo",
            Stage::Compute => "out",
        }
    }

    /// `iter_property`
    pub(super) fn property(&mut self, prop: Prop, v: u32) -> Res<()> {
        match prop {
            Prop::FsColor0WritesAllCbufs => self.write_all_cbufs = v == 1,
            Prop::FsCoordOrigin => self.fs_lower_left_origin = v != 0,
            Prop::FsCoordPixelCenter => self.fs_integer_center = v != 0,
            Prop::FsDepthLayout => {
                self.fs_depth_layout = v;
            }
            Prop::GsInputPrim => self.gs_in_prim = v,
            Prop::GsOutputPrim => self.gs_out_prim = v,
            Prop::GsMaxOutputVertices => self.gs_max_vertices = v.min(i32::MAX as u32),
            Prop::GsInvocations => {
                self.gs_invocations = v.min(i32::MAX as u32);
            }
            Prop::NumClipDistEnabled | Prop::NumCullDistEnabled => {
                if prop == Prop::NumClipDistEnabled {
                    self.num_clip_prop = v;
                } else {
                    self.num_cull_prop = v;
                }
                if self.num_clip_prop.saturating_add(self.num_cull_prop) > 8 {
                    return fail("more than 8 clip and cull distances");
                }
            }
            Prop::TcsVerticesOut => self.tcs_vertices_out = v.min(i32::MAX as u32),
            Prop::TesPrimMode => self.tes_prim = v,
            Prop::TesSpacing => self.tes_spacing = v,
            Prop::TesVertexOrderCw => self.tes_cw = v != 0,
            Prop::TesPointMode => self.tes_point_mode = v != 0,
            Prop::FsEarlyDepthStencil => self.early_depth_stencil = v != 0,
            Prop::FsPostDepthCoverage => {
                if v != 0 {
                    self.req |= req::POST_DEPTH_COVERAGE;
                }
            }
            Prop::CsFixedBlockWidth => self.cs_block[0] = v.min(i32::MAX as u32),
            Prop::CsFixedBlockHeight => self.cs_block[1] = v.min(i32::MAX as u32),
            Prop::CsFixedBlockDepth => self.cs_block[2] = v.min(i32::MAX as u32),
            Prop::FsBlendEquationAdvanced => {
                self.blend_equation_advanced = v;
                self.req |= req::BLEND_EQUATION_ADVANCED;
            }
            // Handled by `separable_program`.
            Prop::SeparableProgram => {}
        }
        Ok(())
    }

    /// `iter_declaration`
    pub(super) fn declaration(&mut self, d: &Decl) -> Res<()> {
        match d.file {
            File::In => self.decl_input(d),
            File::Out => self.decl_output(d),
            File::Temp => self.decl_temp(d),
            File::Samp => {
                check_range("sampler", d.last, 32)?;
                for i in d.first..=d.last {
                    self.samplers_used |= bit32(i);
                }
                Ok(())
            }
            File::Sview => self.decl_sampler_view(d),
            File::Image => self.decl_image(d),
            File::Buffer => {
                check_range("buffer", d.last, 32)?;
                for i in d.first..=d.last {
                    self.ssbo_used |= bit32(i);
                    if d.atomic {
                        self.ssbo_atomic |= bit32(i);
                    }
                }
                self.ssbo_last = self.ssbo_last.max(d.last as i32);
                if self.ssbo_binding(d.last.max(self.ssbo_last as u32)) >= MAX_COMBINED_SSBO {
                    return fail("too many shader storage buffers");
                }
                Ok(())
            }
            File::Const => self.decl_const(d),
            File::Addr => {
                check_range("address register", d.last, MAX_ADDRESS as usize)?;
                self.num_address = self.num_address.max(d.last + 1);
                Ok(())
            }
            File::Sv => {
                if self.sysvals.len() >= 32 {
                    return fail("too many system values");
                }
                let Some((glsl, features)) = sysvalue(d.semantic) else {
                    return fail(format!("unsupported system value {:?}", d.semantic));
                };
                self.req |= features;
                if d.semantic == Semantic::DrawId {
                    self.uses_virgl_block = true;
                    self.reads_drawid = true;
                }
                self.sysvals.push(SysVal { first: d.first, name: d.semantic, glsl });
                Ok(())
            }
            File::Memory => {
                self.has_memory = true;
                Ok(())
            }
            File::HwAtomic => {
                let buffer = d.dim.unwrap_or(0);
                if self.atomics.len() >= 32 {
                    return fail("too many atomic counter ranges");
                }
                self.atomics.push(AtomicRange { buffer, offset: d.first, size: d.last - d.first + 1 });
                Ok(())
            }
            f => fail(format!("unsupported declaration of file {f:?}")),
        }
    }

    fn decl_const(&mut self, d: &Decl) -> Res<()> {
        let dim = d.dim.unwrap_or(0);
        check_range("constant buffer", dim, 32)?;
        if dim != 0 {
            self.ubo_used |= bit32(dim);
            let size = &mut self.ubo_sizes[dim as usize];
            *size = (*size).max(d.last + 1);
        } else {
            self.num_consts = self.num_consts.max(d.last + 1);
        }
        Ok(())
    }

    /// `allocate_temp_range`
    fn decl_temp(&mut self, d: &Decl) -> Res<()> {
        check_range("temporary", d.last, MAX_TEMP as usize)?;
        if self.temp_map.len() <= d.last as usize {
            self.temp_map.resize(d.last as usize + 1, 0);
        }
        let array = d.array_id > 0;
        for i in d.first..=d.last {
            if self.temp_map[i as usize] != 0 {
                return fail(format!("temporary {i} is declared twice"));
            }
            if !array || i == d.first {
                self.temps.push(TempRange { first: i, last: if array { d.last } else { i }, array, precise: false });
            }
            self.temp_map[i as usize] = self.temps.len() as u16;
        }
        Ok(())
    }

    /// `add_samplers`
    fn decl_sampler_view(&mut self, d: &Decl) -> Res<()> {
        check_range("sampler view", d.last, 32)?;
        let s = Sampler { tex: d.sview.0, ret: d.sview.1 };
        for i in d.first..=d.last {
            self.samplers[i as usize] = s;
        }
        if self.is_indirect(File::Samp) {
            if let Some(a) = self.sampler_arrays.last_mut() {
                let base = self.samplers[a.first as usize];
                if a.first + a.size == d.first && base.tex == s.tex && base.ret == s.ret {
                    a.size += d.last - d.first + 1;
                    return Ok(());
                }
            }
            if find_array(&self.sampler_arrays, d.first as i32).is_some()
                || find_array(&self.sampler_arrays, d.last as i32).is_some()
            {
                return fail("overlapping sampler view declarations");
            }
            self.sampler_arrays.push(ResArray { first: d.first, size: d.last - d.first + 1 });
        }
        Ok(())
    }

    /// `add_images`
    fn decl_image(&mut self, d: &Decl) -> Res<()> {
        check_range("image", d.last, 32)?;
        for i in d.first..=d.last {
            if self.images_used & bit32(i) != 0 {
                return fail(format!("image {i} is declared twice"));
            }
            self.images[i as usize].decl = d.image;
            self.images_used |= bit32(i);
        }
        if self.is_indirect(File::Image) {
            if let Some(a) = self.image_arrays.last_mut() {
                if a.first + a.size == d.first && self.images[a.first as usize].decl == d.image {
                    a.size += d.last - d.first + 1;
                    return Ok(());
                }
            }
            self.image_arrays.push(ResArray { first: d.first, size: d.last - d.first + 1 });
        }
        Ok(())
    }

    /// The parts of an `Io` that inputs and outputs fill in the same way. `None` when it is a repetition.
    fn new_io(&mut self, d: &Decl, known: &[Io]) -> Res<Option<Io>> {
        if known.iter().any(|x| {
            x.name == d.semantic && x.sid == d.sid && x.first == d.first && x.array_id == d.array_id
        }) {
            return Ok(None);
        }
        check_range("input or output", known.len() as u32, MAX_IO)?;
        check_range("input or output", d.last, MAX_IO)?;
        let size = d.last - d.first + 1;
        let limit = match d.semantic {
            Semantic::Generic | Semantic::Patch => 64,
            Semantic::TexCoord => 8,
            Semantic::ClipDist => 2,
            _ => 32,
        };
        // Vertex inputs have no semantic, and other registers of a range share their index.
        let last_sid = match d.semantic {
            Semantic::Generic | Semantic::Patch | Semantic::TexCoord | Semantic::ClipDist => d.sid + size - 1,
            _ => d.sid,
        };
        check_range("semantic index", last_sid, limit)?;
        self.next_io_id += 1;
        Ok(Some(Io {
            id: self.next_io_id,
            name: d.semantic,
            sid: d.sid,
            first: d.first,
            last: d.last,
            size,
            parent: None,
            offset: 0,
            array_id: d.array_id,
            interpolate: d.interpolate,
            location: d.location,
            glsl: String::new(),
            ty: Base::F,
            stream: 0,
            invariant: false,
            precise: false,
            builtin: false,
            gl_block: false,
            scalar: false,
            fbfetch: false,
        }))
    }

    /// Finishes a generic, texture coordinate or patch: notes that the guest uses arrays.
    fn note_array(&mut self, io: &Io) {
        if io.first != io.last || io.array_id > 0 {
            self.guest_sent_io_arrays = true;
        }
    }

    pub(super) fn decl_input(&mut self, d: &Decl) -> Res<()> {
        let known = std::mem::take(&mut self.inputs);
        let io = self.new_io(d, &known);
        self.inputs = known;
        let Some(mut io) = io? else { return Ok(()) };

        let fragment = self.stage == Stage::Fragment;
        let per_vertex = matches!(self.stage, Stage::Geometry | Stage::TessCtrl | Stage::TessEval);
        if self.stage == Stage::Vertex {
            self.attrib_input_mask |= (io.first..=io.last).fold(0, |m, i| m | bit32(i));
            io.ty = int_type(self.key.vs.attrib_signed_int_bitmask, self.key.vs.attrib_unsigned_int_bitmask, io.first);
        }
        if fragment && io.location == InterpLoc::Sample {
            self.has_sample_input = true;
        }
        if fragment && io.interpolate == Interpolate::Linear {
            self.has_noperspective = true;
        }

        let mut prefix = self.input_prefix();
        let builtin = |io: &mut Io, name: &str| {
            io.builtin = true;
            io.glsl = name.into();
        };
        match io.name {
            Semantic::Color if fragment && self.key.color_two_side && io.sid < 2 => {
                self.color_in_mask |= bit32(io.sid);
            }
            Semantic::PrimId if self.stage == Stage::Geometry || fragment => {
                builtin(&mut io, if fragment { "gl_PrimitiveID" } else { "gl_PrimitiveIDIn" });
                io.scalar = true;
                io.ty = Base::I;
            }
            Semantic::ViewportIndex | Semantic::Layer if fragment => {
                let name = if io.name == Semantic::Layer { "gl_Layer" } else { "gl_ViewportIndex" };
                builtin(&mut io, name);
                io.scalar = true;
                io.ty = Base::I;
            }
            Semantic::PSize if per_vertex => {
                builtin(&mut io, "gl_PointSize");
                io.scalar = true;
                io.gl_block = true;
                self.has_psize_in = true;
            }
            Semantic::ClipDist if per_vertex || fragment => {
                builtin(&mut io, "gl_ClipDistance");
                io.gl_block = per_vertex;
                self.num_in_clip_dist += 4 * io.size;
                self.guest_sent_io_arrays |= io.size > 1;
            }
            Semantic::Position if per_vertex => {
                builtin(&mut io, "gl_Position");
                io.gl_block = true;
            }
            Semantic::Position if fragment => builtin(&mut io, "gl_FragCoord"),
            Semantic::TessOuter | Semantic::TessInner if self.stage == Stage::TessEval => {
                builtin(&mut io, "gl_TessLevel");
            }
            Semantic::Face if fragment => {
                builtin(&mut io, "(gl_FrontFacing ? 1.0 : -1.0)");
                io.scalar = true;
            }
            Semantic::PCoord if fragment => builtin(&mut io, "vec4(gl_PointCoord, 0.0, 1.0)"),
            Semantic::Generic | Semantic::TexCoord
                if fragment && self.key.fs.coord_replace & bit32(io.sid) != 0 =>
            {
                builtin(&mut io, "vec4(gl_PointCoord, 0.0, 1.0)");
            }
            Semantic::Patch => {
                if self.stage == Stage::TessEval {
                    prefix = "patch";
                }
                self.note_array(&io);
            }
            Semantic::Generic | Semantic::TexCoord => self.note_array(&io),
            _ => {}
        }
        if self.num_in_clip_dist > 8 {
            return fail("more than 8 clip distances");
        }

        if !io.builtin {
            let array = self.key.in_arrays.iter().find(|a| {
                a.name == io.name && a.sid <= io.sid && io.sid - a.sid <= a.size && a.size < MAX_IO as u32
            });
            if let Some(a) = array {
                let element = io.sid - a.sid;
                if let Some(root) = self.inputs.iter().find(|x| x.name == a.name && x.sid == a.sid && x.is_array()) {
                    io.parent = Some(root.id);
                    io.offset = element;
                } else {
                    io.sid = a.sid;
                    io.offset = element;
                    io.size = (a.size + 1).max(element + io.size);
                }
            }
            io.glsl = if io.name == Semantic::Patch {
                format!("{prefix}{}", io.sid)
            } else {
                format!("{prefix}{}", varying_suffix(io.name, io.sid, io.first))
            };
        }
        if io.parent.is_none() && !io.builtin {
            overlap(&mut self.inputs, &mut io);
        }

        let back = (!io.builtin && io.name == Semantic::Color && self.color_in_mask & bit32(io.sid) != 0).then(|| {
            self.next_io_id += 1;
            Io {
                id: self.next_io_id,
                name: Semantic::BColor,
                glsl: format!("{prefix}_bc{}", io.sid),
                ..io.clone()
            }
        });
        self.inputs.push(io);
        self.inputs.extend(back);
        Ok(())
    }

    pub(super) fn decl_output(&mut self, d: &Decl) -> Res<()> {
        let known = std::mem::take(&mut self.outputs);
        let io = self.new_io(d, &known);
        self.outputs = known;
        let Some(mut io) = io? else { return Ok(()) };
        io.invariant = d.invariant;

        let fragment = self.stage == Stage::Fragment;
        let geometry = self.stage == Stage::Geometry;
        let vertex = self.stage == Stage::Vertex;
        let tcs = self.stage == Stage::TessCtrl;
        let mut prefix = self.output_prefix();
        let builtin = |io: &mut Io, name: &str, scalar: bool, ty: Base| {
            io.builtin = true;
            io.glsl = name.into();
            io.scalar = scalar;
            io.ty = ty;
        };
        match io.name {
            Semantic::Position if fragment => builtin(&mut io, "gl_FragDepth", true, Base::F),
            Semantic::Position => {
                builtin(&mut io, "gl_Position", false, Base::F);
                io.gl_block = tcs;
            }
            Semantic::Stencil if fragment => {
                builtin(&mut io, "gl_FragStencilRefARB", true, Base::I);
                self.req |= req::STENCIL_EXPORT;
            }
            Semantic::SampleMask if fragment => {
                builtin(&mut io, "gl_SampleMask[0]", true, Base::I);
            }
            Semantic::ClipDist => {
                builtin(&mut io, "gl_ClipDistance", false, Base::F);
                io.gl_block = tcs;
                self.num_out_clip_dist += 4 * io.size;
                self.guest_sent_io_arrays |= io.size > 1;
                if self.num_out_clip_dist > 8 {
                    return fail("more than 8 clip distances");
                }
            }
            Semantic::ClipVertex => {
                io.invariant = false;
                self.has_clipvertex = true;
            }
            Semantic::Color if fragment => {
                io.ty = int_type(
                    self.key.fs.cbufs_signed_int_bitmask as u32,
                    self.key.fs.cbufs_unsigned_int_bitmask as u32,
                    io.sid,
                );
            }
            Semantic::Color => self.color_out_mask |= bit32(io.sid),
            Semantic::BColor => self.color_out_mask |= bit32(io.sid.saturating_add(2)),
            Semantic::PSize if !fragment => {
                builtin(&mut io, "gl_PointSize", true, Base::F);
                io.gl_block = tcs;
                self.has_psize_out = true;
            }
            Semantic::Layer if geometry || (vertex && self.cfg.has_vs_layer) => {
                builtin(&mut io, "gl_Layer", true, Base::I);
                if vertex {
                    self.req |= req::VS_LAYER;
                }
            }
            Semantic::PrimId if geometry => builtin(&mut io, "gl_PrimitiveID", true, Base::I),
            Semantic::ViewportIndex if geometry || (vertex && self.cfg.has_vs_viewport_index) => {
                builtin(&mut io, "gl_ViewportIndex", true, Base::I);
                if vertex {
                    self.req |= req::VS_LAYER;
                }
            }
            Semantic::TessOuter | Semantic::TessInner if tcs => {
                let name = if io.name == Semantic::TessOuter { "gl_TessLevelOuter" } else { "gl_TessLevelInner" };
                builtin(&mut io, name, false, Base::F);
            }
            Semantic::Patch => {
                if tcs {
                    prefix = "patch";
                }
                self.note_array(&io);
            }
            Semantic::Generic | Semantic::TexCoord => self.note_array(&io),
            _ => {}
        }
        if !io.builtin {
            io.glsl = if io.name == Semantic::Patch {
                format!("{prefix}{}", io.sid)
            } else {
                format!("{prefix}{}", varying_suffix(io.name, io.sid, io.first))
            };
            overlap(&mut self.outputs, &mut io);
        }
        self.outputs.push(io);
        Ok(())
    }

    /// Everything between the last declaration and the first instruction.
    pub(super) fn start_main(&mut self) -> Res<()> {
        self.in_main = true;
        if self.write_all_cbufs {
            let ty = if self.key.fs.cbufs_unsigned_int_bitmask != 0 {
                Base::U
            } else if self.key.fs.cbufs_signed_int_bitmask != 0 {
                Base::I
            } else {
                Base::F
            };
            for o in self.outputs.iter_mut().filter(|o| o.name == Semantic::Color) {
                o.ty = ty;
            }
        }
        if self.stage != Stage::Vertex && self.stage != Stage::Compute {
            self.add_missing_inputs()?;
        }
        self.collapse_io();
        if self.stage == Stage::Vertex && self.is_indirect(File::In) {
            self.collapse_attributes();
        }

        self.main.push_str("void main(void)\n{\n");
        if self.stage == Stage::Fragment {
            let prefix = self.input_prefix();
            for i in bits(self.color_in_mask) {
                body!(self, "realcolor{i} = gl_FrontFacing ? {prefix}_c{i} : {prefix}_bc{i};");
            }
            if self.fs_uses_clipdist {
                self.load_clip_distances();
            }
        }
        self.prepare_stream_output()?;
        // Before GLSL 4.30 inputs have to be as invariant as the outputs that feed them.
        for i in &mut self.inputs {
            let slot = varying_slot(i.name, i.sid);
            i.invariant = self.key.force_invariant_inputs[slot as usize / 32] & bit32(slot % 32) != 0;
        }
        Ok(())
    }

    /// `emit_fs_clipdistance_load`
    fn load_clip_distances(&mut self) {
        let (clip, cull) = (self.key.num_in_clip as u32, self.key.num_in_cull as u32);
        let (clip, cull) = if clip + cull > 0 { (clip.min(8), cull.min(8)) } else { (self.num_in_clip_dist, 0) };
        for i in 0..(clip + cull).min(8) {
            let (name, index) = if i < clip { ("Clip", i) } else { ("Cull", i - clip) };
            let c = ["x", "y", "z", "w"][i as usize % 4];
            body!(self, "clip_dist_temp[{}].{c} = gl_{name}Distance[{index}];", i / 4);
        }
    }

    /// `add_missing_inputs`: varyings the previous stage writes and this shader does not declare.
    fn add_missing_inputs(&mut self) -> Res<()> {
        let mut declared = [0u64; 3];
        let mut next = 0;
        for i in &self.inputs {
            next = next.max(i.last + 1);
            match i.name {
                Semantic::Generic => declared[0] |= i.declared_mask(),
                Semantic::TexCoord => declared[1] |= i.declared_mask(),
                Semantic::Patch => declared[2] |= i.declared_mask(),
                _ => {}
            }
        }
        let missing = [
            (Semantic::Generic, self.key.in_generic_expected_mask & !declared[0]),
            (Semantic::TexCoord, self.key.in_texcoord_expected_mask & 0xff & !declared[1]),
            (Semantic::Patch, self.key.in_patch_expected_mask & !declared[2]),
        ];
        let prefix = self.input_prefix();
        for (name, mut mask) in missing {
            while mask != 0 {
                let mut sid = mask.trailing_zeros();
                let mut size = 1;
                if let Some(a) = self.key.in_arrays.iter().find(|a| {
                    a.name == name && a.sid <= sid && sid - a.sid <= a.size && a.size < MAX_IO as u32
                }) {
                    sid = a.sid;
                    size = a.size + 1;
                }
                mask &= !mask64(sid, size) & !(1 << mask.trailing_zeros());
                if self.inputs.len() >= 2 * MAX_IO {
                    return fail("too many inputs");
                }
                let glsl = if name == Semantic::Patch {
                    format!("patch{sid}")
                } else {
                    format!("{prefix}{}", varying_suffix(name, sid, 0))
                };
                self.next_io_id += 1;
                self.inputs.push(Io {
                    id: self.next_io_id,
                    name,
                    sid,
                    first: next,
                    last: next + size - 1,
                    size,
                    parent: None,
                    offset: 0,
                    array_id: 0,
                    interpolate: Interpolate::Constant,
                    location: InterpLoc::Center,
                    glsl,
                    ty: Base::F,
                    stream: 0,
                    invariant: false,
                    precise: false,
                    builtin: false,
                    gl_block: false,
                    scalar: false,
                    fbfetch: false,
                });
                next += size;
            }
        }
        self.inputs.sort_by_key(|i| (i.name, i.sid));
        Ok(())
    }

    /// `handle_io_arrays`
    pub(super) fn collapse_io(&mut self) {
        if self.guest_sent_io_arrays {
            // Array ids are not numbered consistently across shaders.
            for ios in [&mut self.inputs, &mut self.outputs] {
                let arrays =
                    ios.iter_mut().filter(|i| matches!(i.name, Semantic::Generic | Semantic::Patch) && i.array_id > 0);
                for (id, io) in arrays.enumerate() {
                    io.array_id = id as u32 + 1;
                }
            }
            return;
        }
        if self.stage != Stage::Vertex && (self.is_indirect(File::In) || self.key.require_input_arrays) {
            self.has_input_arrays =
                collapse(&mut self.inputs, Semantic::Generic) | collapse(&mut self.inputs, Semantic::Patch);
        }
        if self.stage != Stage::Fragment && (self.is_indirect(File::Out) || self.key.require_output_arrays) {
            self.has_output_arrays =
                collapse(&mut self.outputs, Semantic::Generic) | collapse(&mut self.outputs, Semantic::Patch);
        }
    }

    /// `rewrite_vs_pos_array`: one array for all attributes, because the guest indexes them.
    fn collapse_attributes(&mut self) {
        let Some((first, last)) = self.inputs.iter().fold(None, |r: Option<(u32, u32)>, i| {
            Some(r.map_or((i.first, i.last), |r| (r.0.min(i.first), r.1.max(i.last))))
        }) else {
            return;
        };
        if first == last {
            return;
        }
        let Some(root) = self.inputs.iter().position(|i| i.first == first) else { return };
        let id = self.inputs[root].id;
        for i in &mut self.inputs {
            i.offset = i.first - first;
            i.parent = (i.id != id).then_some(id);
        }
        self.inputs[root].size = last - first + 1;
    }
}

/// `map_overlapping_io_array`: declarations that share registers become one GLSL array.
fn overlap(ios: &mut [Io], new: &mut Io) {
    let hit = ios.iter().find(|o| {
        !o.builtin
            && o.interpolate == new.interpolate
            && o.name == new.name
            && ((o.first <= new.first && o.last > new.first) || (o.first < new.last && o.last >= new.last))
    });
    let Some(hit) = hit else { return };
    // Element of the existing array where the new declaration starts.
    let delta = hit.offset as i64 + new.first as i64 - hit.first as i64;
    let root = hit.parent.unwrap_or(hit.id);
    if delta >= 0 {
        new.parent = Some(root);
        new.offset = delta as u32;
        let end = new.offset + new.size;
        if let Some(r) = ios.iter_mut().find(|o| o.id == root) {
            r.size = r.size.max(end);
        }
    } else {
        let shift = (-delta) as u32;
        for o in ios.iter_mut().filter(|o| o.id == root || o.parent == Some(root)) {
            if o.id == root {
                new.size = new.size.max(shift + o.size);
            }
            o.parent = Some(new.id);
            o.offset += shift;
        }
    }
}

/// `collapse_vars_to_arrays`: joins neighbours with consecutive semantic indices.
fn collapse(ios: &mut [Io], name: Semantic) -> bool {
    let mut any = false;
    let mut root: Option<usize> = None;
    for i in 0..ios.len() {
        if ios[i].name != name || ios[i].builtin || ios[i].is_array() {
            root = None;
            continue;
        }
        if let Some(r) = root {
            let n = ios[r].size;
            if ios[i].sid == ios[r].sid + n {
                ios[i].parent = Some(ios[r].id);
                ios[i].offset = n;
                ios[r].size += 1;
                any = true;
                continue;
            }
        }
        root = Some(i);
    }
    any
}
