//! From a shader of Metal to one of Vulkan: its bindings, inputs and outputs. The code itself is in [`crate::emit`].

use crate::emit::{Emitter, Reg};
use crate::interface::Place;
use crate::module::Type;
use crate::spirv::{Id, MAIN, class, op};
use crate::{Result, Shader, Stage, error};

/// What the pipeline adds to the shader.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Descriptor set of this stage.
    pub set: u32,
    /// Names of what the vertex function hands over; their order gives the locations.
    pub links: Vec<String>,
    /// Slots of samplers that take coordinates in pixels.
    pub pixel_samplers: Vec<u32>,
    pub threadgroup: [u32; 3],
    /// The vertices are drawn as points.
    pub points: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dimension {
    D1,
    D2,
    D3,
    Cube,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Resource {
    /// A uniform buffer with the 64-bit addresses of [`Translated::buffers`].
    Addresses,
    Texture { slot: u32, dimension: Dimension, array: bool, samples: bool, integer: bool },
    /// Written, or read without a sampler from a texture that is also written.
    Image { slot: u32, dimension: Dimension, array: bool, integer: bool },
    Sampler { slot: u32 },
    /// A sampler written in the shader; see [`FixedSampler`].
    Fixed(FixedSampler),
}

/// The bits of a `constexpr sampler`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FixedSampler(pub u64);

impl FixedSampler {
    /// Metal's number for the address mode of s, t or r, as in the shader: 0 zero, 1 edge, 2 repeat, 3 mirror, 4 border.
    pub fn address(self, axis: u32) -> u32 {
        (self.0 >> (3 * axis)) as u32 & 7
    }
    pub fn linear_mag(self) -> bool {
        self.0 >> 9 & 3 == 1
    }
    pub fn linear_min(self) -> bool {
        self.0 >> 11 & 3 == 1
    }
    /// 0 none, 1 nearest, 2 linear.
    pub fn mip(self) -> u32 {
        (self.0 >> 13) as u32 & 3
    }
    pub fn pixels(self) -> bool {
        self.0 >> 15 & 1 != 0
    }
}

/// Number of the binding in the set of the stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Binding {
    pub binding: u32,
    pub resource: Resource,
}

#[derive(Debug, Clone, Default)]
pub struct Translated {
    pub words: Vec<u32>,
    pub bindings: Vec<Binding>,
    /// Slots of the buffers whose addresses the shader reads, in order.
    pub buffers: Vec<u32>,
    /// Attributes the vertex function reads.
    pub attributes: Vec<u32>,
    /// Names for [`Options::links`] of the fragment function.
    pub links: Vec<String>,
}

/// What a texture is, from its Metal type: `texture2d_array<float, sample>`.
fn texture(place: &Place) -> Result<(Dimension, bool, bool, bool, bool)> {
    let (kind, rest) = place.ty.split_once('<').ok_or_else(|| error!("texture of type {}", place.ty))?;
    let plain = kind.trim_start_matches("texture").trim_start_matches("depth");
    let dimension = match plain.split('_').next().unwrap_or_default() {
        "1d" => Dimension::D1,
        "2d" => Dimension::D2,
        "3d" => Dimension::D3,
        "cube" => Dimension::Cube,
        _ => return Err(error!("texture of type {}", place.ty)),
    };
    let integer = ["int", "uint", "short", "ushort"].iter().any(|t| rest.split([',', '>']).next() == Some(*t));
    Ok((dimension, plain.contains("array"), plain.contains("ms"), integer, rest.contains("write")))
}

pub fn translate(shader: &Shader, options: &Options) -> Result<Translated> {
    let (stage, places) = (shader.stage(), &shader.interface);
    let mut e = Emitter::new(&shader.module);
    let mut out = Translated::default();
    e.b.capability(1);
    e.sampled_level = stage != Stage::Fragment;

    let slots: Vec<u32> = places.inputs.iter().filter(|p| p.role == "buffer").map(|p| p.slot).collect();
    let addresses = if slots.is_empty() { None } else { Some(address_block(&mut e, slots.len() as u32, options.set)) };
    if addresses.is_some() {
        out.bindings.push(Binding { binding: 0, resource: Resource::Addresses });
    }
    out.buffers = slots;

    let function = &shader.module.functions[places.function];
    let Type::Function { arguments, .. } = shader.module.ty(function.ty) else { return Err(error!("function without a type")) };
    if arguments.len() != places.inputs.len() {
        return Err(error!("{} arguments, {} of them described", arguments.len(), places.inputs.len()));
    }
    let (mut next, mut buffer) = (1, 0);
    let mut regs = Vec::new();
    for (place, &ty) in places.inputs.iter().zip(arguments) {
        let mut bind = |e: &mut Emitter, resource: Resource, ty: Id| {
            let id = e.b.global(class::CONSTANT, ty);
            e.b.decorate(&[id, 34, options.set]);
            e.b.decorate(&[id, 33, next]);
            out.bindings.push(Binding { binding: next, resource });
            next += 1;
            id
        };
        let reg = match place.role.as_str() {
            "buffer" => {
                let (block, member) = addresses.ok_or_else(|| error!("no buffers"))?;
                let index = e.b.u32(buffer);
                buffer += 1;
                let at = e.b.run(op::AccessChain, member, &[block, index]);
                let long = e.b.long();
                Reg::Id(e.b.run(op::Load, long, &[at]))
            }
            "texture" => {
                let (dimension, array, samples, integer, written) = texture(place)?;
                let image = e.image_type(dimension, array, samples, integer, written);
                let slot = place.slot;
                let resource = if written {
                    Resource::Image { slot, dimension, array, integer }
                } else {
                    Resource::Texture { slot, dimension, array, samples, integer }
                };
                let id = bind(&mut e, resource, image);
                if written {
                    e.b.decorate(&[id, 25]); // nothing is read from it here
                }
                Reg::Texture(crate::emit::Texture { id, ty: image, dimension, array, samples, integer, written })
            }
            "sampler" => {
                let ty = e.b.ty(op::TypeSampler, &[]);
                let id = bind(&mut e, Resource::Sampler { slot: place.slot }, ty);
                Reg::Sampler { id, pixels: options.pixel_samplers.contains(&place.slot) }
            }
            role => {
                let id = input(&mut e, stage, place, role, ty, options)?;
                if role == "vertex_input" {
                    out.attributes.push(place.slot);
                }
                Reg::Id(id)
            }
        };
        regs.push(reg);
    }
    // Samplers written in the shader, wherever they are used.
    for (v, bits) in e.fixed_samplers() {
        let ty = e.b.ty(op::TypeSampler, &[]);
        let id = e.b.global(class::CONSTANT, ty);
        e.b.decorate(&[id, 34, options.set]);
        e.b.decorate(&[id, 33, next]);
        out.bindings.push(Binding { binding: next, resource: Resource::Fixed(FixedSampler(bits)) });
        next += 1;
        e.samplers.insert(v, Reg::Sampler { id, pixels: FixedSampler(bits).pixels() });
    }

    let result = e.function(places.function, regs)?;
    outputs(&mut e, shader, result, options, &mut out)?;
    let model = match stage {
        Stage::Vertex => 0,
        Stage::Fragment => {
            e.b.mode(&[MAIN, 7]); // the origin is the top left corner, as in Metal
            4
        }
        Stage::Kernel => {
            let [x, y, z] = options.threadgroup.map(|n| n.max(1));
            e.b.mode(&[MAIN, 17, x, y, z]);
            5
        }
    };
    out.words = e.b.finish(model);
    Ok(out)
}

/// A uniform buffer of `n` 64-bit addresses: its variable, and the type of a pointer to one of them.
fn address_block(e: &mut Emitter, n: u32, set: u32) -> (Id, Id) {
    let long = e.b.long();
    let block = e.b.new_type(op::TypeStruct, &vec![long; n as usize]);
    e.b.decorate(&[block, 2]);
    for i in 0..n {
        e.b.decorate_member(&[block, i, 35, 8 * i]);
    }
    let id = e.b.global(class::UNIFORM, block);
    e.b.decorate(&[id, 34, set]);
    e.b.decorate(&[id, 33, 0]);
    (id, e.b.ty(op::TypePointer, &[class::UNIFORM, long]))
}

fn input(e: &mut Emitter, stage: Stage, p: &Place, role: &str, ty: usize, options: &Options) -> Result<Id> {
    let want = e.reg_type(ty)?;
    let (uint, float) = (e.b.uint(), e.b.float());
    // Role, number in SPIR-V, and the type it has there.
    let (builtin, vector) = match (stage, role) {
        (Stage::Vertex, "vertex_id") => (42, uint),
        (Stage::Vertex, "instance_id") => (43, uint),
        (Stage::Fragment, "position") => (15, e.b.vector(float, 4)),
        (Stage::Fragment, "point_coord") => (16, e.b.vector(float, 2)),
        (Stage::Fragment, "front_facing") => (17, e.b.boolean()),
        (Stage::Kernel, "thread_position_in_grid") => (28, e.b.vector(uint, 3)),
        (Stage::Kernel, "threadgroup_position_in_grid") => (26, e.b.vector(uint, 3)),
        (Stage::Kernel, "thread_position_in_threadgroup") => (27, e.b.vector(uint, 3)),
        (Stage::Kernel, "threadgroups_per_grid") => (24, e.b.vector(uint, 3)),
        (Stage::Kernel, "thread_index_in_threadgroup") => (29, uint),
        (Stage::Vertex, "vertex_input") => {
            let id = e.b.global(class::INPUT, want);
            e.b.decorate(&[id, 30, p.slot]);
            return Ok(e.b.run(op::Load, want, &[id]));
        }
        (Stage::Fragment, "fragment_input") => {
            let Some(location) = options.links.iter().position(|l| *l == p.link) else { return e.zero(ty) };
            let id = e.b.global(class::INPUT, want);
            e.b.decorate(&[id, 30, location as u32]);
            if p.flat || e.is_integer(ty) {
                e.b.decorate(&[id, 14]);
            } else {
                if p.linear {
                    e.b.decorate(&[id, 13]);
                }
                if p.centroid {
                    e.b.decorate(&[id, 16]);
                }
            }
            return Ok(e.b.run(op::Load, want, &[id]));
        }
        _ => return Err(error!("input {role} not supported")),
    };
    let id = e.b.global(class::INPUT, vector);
    e.b.decorate(&[id, 11, builtin]);
    let all = e.b.run(op::Load, vector, &[id]);
    if want == vector {
        return Ok(all);
    }
    // Kernels may ask for fewer coordinates.
    match (vector != uint, e.width(ty)) {
        (true, 1) => Ok(e.b.run(op::CompositeExtract, uint, &[all, 0])),
        (true, 2) => Ok(e.b.run(op::VectorShuffle, want, &[all, all, 0, 1])),
        _ => Err(error!("input {role} of another type")),
    }
}

fn outputs(e: &mut Emitter, shader: &Shader, result: Option<(Id, usize)>, options: &Options, out: &mut Translated) -> Result<()> {
    let places = &shader.interface.outputs;
    let Some((value, ty)) = result else { return Ok(()) };
    let fields = match shader.module.ty(ty) {
        Type::Struct { fields, .. } => Some(fields.clone()),
        _ => None,
    };
    let mut sized = false;
    for (i, p) in places.iter().enumerate() {
        let (part, ty) = match &fields {
            Some(f) => {
                let ty = *f.get(i).ok_or_else(|| error!("output {} without a value", p.role))?;
                let t = e.reg_type(ty)?;
                (e.b.run(op::CompositeExtract, t, &[value, i as u32]), ty)
            }
            None if i == 0 => (value, ty),
            None => return Err(error!("output {} without a value", p.role)),
        };
        let t = e.reg_type(ty)?;
        let id = e.b.global(class::OUTPUT, t);
        match p.role.as_str() {
            "position" => e.b.decorate(&[id, 11, 0]),
            "point_size" => {
                sized = true;
                e.b.decorate(&[id, 11, 1]);
            }
            "vertex_output" => {
                e.b.decorate(&[id, 30, out.links.len() as u32]);
                out.links.push(p.link.clone());
            }
            "render_target" => e.b.decorate(&[id, 30, p.slot]),
            "depth" => {
                e.b.mode(&[MAIN, 12]);
                e.b.decorate(&[id, 11, 22]);
            }
            role => return Err(error!("output {role} not supported")),
        }
        e.b.act(op::Store, &[id, part]);
    }
    if options.points && !sized && shader.stage() == Stage::Vertex {
        let float = e.b.float();
        let id = e.b.global(class::OUTPUT, float);
        e.b.decorate(&[id, 11, 1]);
        let one = e.b.f32(1.0);
        e.b.act(op::Store, &[id, one]);
    }
    Ok(())
}
