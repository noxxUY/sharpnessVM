//! What runs when a shader ends, or when a geometry shader emits a vertex: transform feedback, clipping, and the
//! fixed function that core profiles lack.
//!
//! Ported from virglrenderer (src/vrend/vrend_shader.c), Copyright (C) 2014, 2015 Red Hat Inc., MIT licence.

use super::operand::swizzle;
use super::*;
use crate::parse::Reg;

impl Ctx<'_> {
    pub(super) fn exit(&mut self) -> Res<()> {
        match self.stage {
            Stage::Vertex | Stage::TessEval => {
                if self.is_last_vertex_stage {
                    self.stream_output()?;
                }
                self.clip_distances();
                if self.is_last_vertex_stage {
                    self.back_colors();
                    self.prescale();
                }
                if self.stage == Stage::Vertex {
                    // Fog the fragment shader reads and this one does not write.
                    for i in bits(self.key.vs.fog_fixup_mask) {
                        body!(self, "vso_f{i} = vec4(0.0, 0.0, 0.0, 1.0);");
                    }
                }
            }
            Stage::TessCtrl => self.clip_distances(),
            Stage::Fragment => self.fragment_exit(),
            Stage::Geometry | Stage::Compute => {}
        }
        Ok(())
    }

    pub(super) fn emit_vertex(&mut self) -> Res<()> {
        self.stream_output()?;
        if self.num_out_clip_dist > 0 || self.key.gs.emit_clip_distance {
            self.clip_distances();
        }
        self.back_colors();
        self.prescale();
        Ok(())
    }

    /// Guest framebuffers may be upside down for GL.
    fn prescale(&mut self) {
        self.uses_virgl_block = true;
        body!(self, "gl_Position.y = gl_Position.y * winsys_adjust_y;");
    }

    /// `prepare_so_movs`: outputs that can be captured as they are, instead of through a copy.
    pub(super) fn prepare_stream_output(&mut self) -> Res<()> {
        let so = self.so;
        if so.outputs.len() > MAX_SO_OUTPUTS {
            return fail("too many stream outputs");
        }
        for (i, o) in so.outputs.iter().enumerate() {
            if o.num_components == 0 || o.num_components > 4 || o.start_component > 4 - o.num_components || o.stream > 3
            {
                return fail("bad stream output");
            }
            let slot = self.outputs.iter().position(|x| (x.first..=x.last).contains(&o.register_index));
            let Some(slot) = slot.filter(|_| self.is_last_vertex_stage) else {
                self.so_write[i] = false;
                continue;
            };
            let io = &self.outputs[slot];
            let clipvertex = io.name == Semantic::ClipVertex;
            // The same variable cannot be captured twice.
            let again = so.outputs[..i].iter().any(|p| p.register_index == o.register_index);
            if o.num_components == 4 && !io.builtin && !o.need_temp && !again {
                self.so_write[i] = false;
                self.clipvertex_so |= clipvertex;
                self.so_names[i] = Some(if clipvertex { "clipv_tmp".into() } else { self.output_name(slot, o.register_index)? });
                let root = io.parent.unwrap_or(io.id);
                for x in self.outputs.iter_mut().filter(|x| x.id == root) {
                    x.stream = o.stream;
                }
            } else {
                self.so_names[i] = Some(format!("tfout{i}"));
            }
        }
        Ok(())
    }

    fn output_name(&self, slot: usize, index: u32) -> Res<String> {
        let r = Reg { file: File::Out, index: index as i32, indirect: None, dim: None };
        self.varying(&self.outputs, &self.outputs[slot], &r, "")
    }

    /// `emit_so_movs`
    fn stream_output(&mut self) -> Res<()> {
        let so = self.so;
        for (i, o) in so.outputs.iter().enumerate().filter(|&(i, _)| self.so_write[i]) {
            let Some(slot) = self.outputs.iter().position(|x| (x.first..=x.last).contains(&o.register_index)) else {
                continue;
            };
            let io = &self.outputs[slot];
            let value = match io.name {
                Semantic::ClipDist => format!("clip_dist_temp[{}]", io.sid + o.register_index - io.first),
                Semantic::ClipVertex => "clipv_tmp".into(),
                _ if io.builtin => Self::builtin_as_vec4(io),
                _ => self.output_name(slot, o.register_index)?,
            };
            let n = o.num_components as usize;
            let s = o.start_component as u8;
            let components = &swizzle([s, s + 1, s + 2, s + 3].map(|c| c & 3));
            let mask = if components.is_empty() { &".xyzw"[..n + 1] } else { &components[..n + 1] };
            body!(self, "tfout{i} = {value}{mask};");
        }
        Ok(())
    }

    /// Sizes of `gl_ClipDistance` and `gl_CullDistance`: what the guest declared, or all it writes.
    pub(super) fn out_clip_cull(&self) -> (u32, u32) {
        if self.num_out_clip_dist == 0 {
            (0, 0)
        } else if self.num_clip_prop + self.num_cull_prop > 0 {
            (self.num_clip_prop, self.num_cull_prop)
        } else {
            (self.num_out_clip_dist, 0)
        }
    }

    /// Whether the shader computes the distances to the guest's user clip planes.
    pub(super) fn has_user_clip_planes(&self) -> bool {
        self.num_out_clip_dist == 0
            && self.is_last_vertex_stage
            && self.outputs.len() + 2 <= MAX_VARYING
            && (self.stage != Stage::Geometry || self.key.gs.emit_clip_distance)
    }

    /// `emit_clip_dist_movs`
    fn clip_distances(&mut self) {
        if self.has_user_clip_planes() {
            self.uses_virgl_block = true;
            let v = if self.has_clipvertex { "clipv_tmp" } else { "gl_Position" };
            body!(self, "if (clip_plane_enabled) {{");
            for i in 0..NUM_CLIP_PLANES {
                body!(self, "\tgl_ClipDistance[{i}] = dot({v}, clipp[{i}]);");
            }
            body!(self, "}}");
        }
        let block = if self.stage == Stage::TessCtrl { "gl_out[gl_InvocationID]." } else { "" };
        let (clip, cull) = self.out_clip_cull();
        for i in 0..clip + cull {
            let (name, n) = if i < clip { ("Clip", i) } else { ("Cull", i - clip) };
            let c = ["x", "y", "z", "w"][i as usize % 4];
            body!(self, "{block}gl_{name}Distance[{n}] = clip_dist_temp[{}].{c};", i / 4);
        }
    }

    /// With two-sided lighting the fragment shader reads both colours, and the guest may write only one:
    /// `(missing, written)`.
    pub(super) fn missing_colors(&self) -> Vec<(String, String)> {
        if !self.is_last_vertex_stage {
            return Vec::new();
        }
        let p = self.output_prefix();
        let has = |name: Semantic, sid: u32| self.outputs.iter().any(|o| o.name == name && o.sid == sid);
        (0..2)
            .filter_map(|i| match (has(Semantic::Color, i), has(Semantic::BColor, i)) {
                (true, false) if self.key.color_two_side => Some((format!("{p}_bc{i}"), format!("{p}_c{i}"))),
                (false, true) => Some((format!("{p}_c{i}"), format!("{p}_bc{i}"))),
                _ => None,
            })
            .collect()
    }

    fn back_colors(&mut self) {
        for (missing, written) in self.missing_colors() {
            body!(self, "{missing} = {written};");
        }
    }

    /// `handle_fragment_proc_exit`
    fn fragment_exit(&mut self) {
        let colors: Vec<(u32, Base)> =
            self.outputs.iter().filter(|o| o.name == Semantic::Color).map(|o| (o.sid, o.ty)).collect();
        let first_is_float = colors.contains(&(0, Base::F));

        if self.key.pstipple_enabled {
            self.uses_virgl_block = true;
            body!(
                self,
                "if ((stipple_pattern[int(gl_FragCoord.y) & 31] & (0x80000000u >> (int(gl_FragCoord.x) & 31))) == 0u) discard;"
            );
        }
        if self.key.add_alpha_test && first_is_float {
            // PIPE_FUNC_*
            match self.key.alpha_test {
                0 => body!(self, "discard;"),
                f @ 1..=6 => {
                    self.uses_virgl_block = true;
                    let op = ["<", "==", "<=", ">", "!=", ">="][f as usize - 1];
                    body!(self, "if (!(fsout_c0.w {op} alpha_ref_val)) discard;");
                }
                _ => {}
            }
        }
        if self.key.fs.cbufs_are_a8_bitmask & 1 != 0 && first_is_float {
            body!(self, "fsout_c0.x = fsout_c0.w;");
        }

        let mut written = colors.clone();
        if self.write_all_cbufs && !colors.is_empty() && colors[0].0 == 0 {
            for i in 1..self.cfg.max_draw_buffers.min(8) {
                if !colors.iter().any(|c| c.0 == i) {
                    body!(self, "fsout_c{i} = fsout_c0;");
                    written.push((i, colors[0].1));
                }
            }
        }
        for (i, ty) in written.into_iter().filter(|c| c.0 < 8) {
            if self.key.fs.swizzle_output_rgb_to_bgr >> i & 1 != 0 {
                body!(self, "fsout_c{i} = fsout_c{i}.zyxw;");
            }
            if self.key.fs.needs_manual_srgb_encode_bitmask >> i & 1 != 0 && ty == Base::F {
                body!(
                    self,
                    "fsout_c{i}.xyz = mix(1.055 * pow(fsout_c{i}.xyz, vec3(1.0 / 2.4)) - 0.055, fsout_c{i}.xyz * 12.92, \
                     lessThanEqual(fsout_c{i}.xyz, vec3(0.0031308)));"
                );
            }
        }
    }
}
