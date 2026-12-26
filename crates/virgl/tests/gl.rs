//! Exercises the renderer on the host's GPU. Skipped where there is no OpenGL 4.5 (CI machines).

use std::time::{Duration, Instant};
use virgl::*;

const BGRA: u32 = 1;
const BGRX: u32 = 2;
const RENDER_TARGET: u32 = 1 << 1;
const SAMPLER_VIEW: u32 = 1 << 3;

fn renderer() -> Option<Renderer> {
    match Renderer::new() {
        Ok(r) => {
            println!("{}", r.gl_info());
            Some(r)
        }
        Err(e) => {
            println!("skipped: {e}");
            None
        }
    }
}

fn texture(format: u32, width: u32, height: u32) -> ResourceCreate {
    ResourceCreate {
        target: 2,
        format,
        bind: RENDER_TARGET | SAMPLER_VIEW,
        width,
        height,
        depth: 1,
        array_size: 1,
        ..Default::default()
    }
}

fn buffer(width: u32, bind: u32) -> ResourceCreate {
    ResourceCreate { target: 0, format: 64, bind, width, height: 1, depth: 1, array_size: 1, ..Default::default() }
}

fn iov(b: &mut [u8]) -> Vec<IoVec> {
    vec![IoVec { ptr: b.as_mut_ptr(), len: b.len() }]
}

fn whole(w: u32, h: u32) -> Transfer {
    Transfer { region: Box3 { w, h, d: 1, ..Default::default() }, ..Default::default() }
}

fn cmd(id: u32, object: u32, payload: &[u32]) -> Vec<u32> {
    let mut v = vec![id | object << 8 | (payload.len() as u32) << 16];
    v.extend_from_slice(payload);
    v
}

fn wait(r: &mut Renderer, fence: u64) {
    r.create_fence(fence);
    let start = Instant::now();
    while !r.poll_fences(Duration::from_millis(50)).contains(&fence) {
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}

fn read_back(r: &mut Renderer, res: u32, w: u32, h: u32) -> Vec<u8> {
    r.readback_start(res, w, h, 7).unwrap();
    let start = Instant::now();
    let mut out = None;
    while out.is_none() {
        assert!(start.elapsed() < Duration::from_secs(10));
        r.readback_poll(&mut |info, data| {
            assert_eq!((info.res, info.width, info.height, info.tag), (res, w, h, 7));
            out = Some(data.to_vec());
        });
    }
    out.unwrap()
}

#[test]
fn capsets_have_the_size_mesa_expects() {
    let Some(r) = renderer() else { return };
    let sizes: Vec<_> = r.capsets().iter().map(|c| (c.0, c.2)).collect();
    // sizeof(struct virgl_caps_v1/v2), and two fields at their offsetof.
    assert_eq!(sizes, [(1, 308), (2, 1408)]);
    let caps = r.capset(2, 2);
    assert_eq!(caps[139 * 4], 23, "host_feature_check_version");
    let name = caps[174 * 4..].split(|&b| b == 0).next().unwrap();
    assert!(r.gl_info().as_bytes().starts_with(name), "renderer");
}

#[test]
fn uploads_and_reads_back_top_down() {
    let Some(mut r) = renderer() else { return };
    let mut mem: Vec<u8> = (0..8 * 4 * 4).map(|i| i as u8).collect();
    r.resource_create(1, &texture(BGRA, 8, 4)).unwrap();
    r.attach_backing(1, iov(&mut mem)).unwrap();
    r.transfer_to_host(0, 1, &whole(8, 4)).unwrap();
    assert_eq!(read_back(&mut r, 1, 8, 4), mem);
    // A smaller box at an offset, from scattered memory.
    let mut parts = [vec![0xaau8; 6], vec![0xbb; 100]];
    let [a, b] = &mut parts;
    let pieces = [iov(a), iov(b)].concat();
    r.attach_backing(1, pieces).unwrap();
    let t = Transfer {
        stride: 32,
        offset: 4,
        region: Box3 { x: 1, y: 2, w: 2, h: 2, d: 1, z: 0 },
        ..Default::default()
    };
    r.transfer_to_host(0, 1, &t).unwrap();
    mem[2 * 32 + 4..][..8].copy_from_slice(&[0xaa, 0xaa, 0xbb, 0xbb, 0xbb, 0xbb, 0xbb, 0xbb]);
    mem[3 * 32 + 4..][..8].fill(0xbb);
    assert_eq!(read_back(&mut r, 1, 8, 4), mem);
    // And back to the guest.
    let mut copy = vec![0; mem.len()];
    r.attach_backing(1, iov(&mut copy)).unwrap();
    r.transfer_from_host(0, 1, &whole(8, 4)).unwrap();
    assert_eq!(copy, mem);
}

#[test]
fn rejects_bad_transfers() {
    let Some(mut r) = renderer() else { return };
    let mut mem = vec![0; 64];
    r.resource_create(1, &texture(BGRA, 4, 4)).unwrap();
    r.attach_backing(1, iov(&mut mem)).unwrap();
    assert!(r.transfer_to_host(0, 1, &whole(5, 4)).is_err());
    assert!(r.transfer_to_host(0, 1, &Transfer { offset: 1, ..whole(4, 4) }).is_err());
    assert!(r.transfer_to_host(0, 1, &Transfer { offset: u64::MAX, ..whole(4, 4) }).is_err());
    assert!(r.transfer_to_host(0, 1, &Transfer { stride: 8, ..whole(4, 4) }).is_err());
    assert!(r.transfer_to_host(0, 1, &Transfer { stride: u32::MAX, ..whole(4, 4) }).is_err());
    assert!(r.transfer_to_host(0, 1, &Transfer { level: 40, ..whole(1, 1) }).is_err());
    assert!(r.transfer_to_host(0, 1, &whole(4, 4)).is_ok());
    assert!(r.resource_create(2, &texture(BGRA, 1 << 30, 4)).is_err());
    assert!(r.resource_create(2, &texture(9999, 4, 4)).is_err());
    assert!(r.readback_start(1, 5, 4, 0).is_err());
}

#[test]
fn at_most_three_readbacks() {
    let Some(mut r) = renderer() else { return };
    r.resource_create(1, &texture(BGRX, 640, 480)).unwrap();
    for i in 0..3 {
        r.readback_start(1, 640, 480, i).unwrap();
    }
    assert!(matches!(r.readback_start(1, 640, 480, 3), Err(Error::ReadbackBusy)));
    let mut tags = Vec::new();
    let start = Instant::now();
    while tags.len() < 3 && start.elapsed() < Duration::from_secs(10) {
        r.readback_poll(&mut |info, _| tags.push(info.tag));
    }
    assert_eq!(tags, [0, 1, 2]);
}

#[test]
fn clears_copies_and_blits() {
    let Some(mut r) = renderer() else { return };
    r.ctx_create(1, "test").unwrap();
    for id in 1..=3 {
        r.resource_create(id, &texture(BGRA, 4, 4)).unwrap();
        r.ctx_attach_resource(1, id);
    }
    let [red, green] = [[1.0f32, 0.0, 0.0, 1.0], [0.0, 1.0, 0.0, 1.0]].map(|c| c.map(f32::to_bits));
    let mut c = cmd(1, 8, &[10, 1, BGRA, 0, 0]);
    c.extend(cmd(5, 0, &[1, 0, 10]));
    c.extend(cmd(7, 0, &[4, red[0], red[1], red[2], red[3], 0, 0, 0]));
    // Lower half (rows 2 and 3) green.
    c.extend(cmd(62, 0, &[4 << 1, 10, green[0], green[1], green[2], green[3], 0, 2, 4, 2]));
    c.extend(cmd(17, 0, &[2, 0, 0, 0, 0, 1, 0, 0, 0, 0, 4, 4, 1]));
    // Upside down, with only the red and green channels: takes the shader path.
    let h = (-4i32) as u32;
    c.extend(cmd(16, 0, &[3, 0, 0, 3, 0, BGRA, 0, 0, 0, 4, 4, 1, 2, 0, BGRA, 0, 4, 0, 4, h, 1]));
    r.submit(1, &c).unwrap();
    let (red, green) = ([0, 0, 255, 255], [0, 255, 0, 255]);
    let want = [[red; 8], [green; 8]].concat().concat();
    assert_eq!(read_back(&mut r, 1, 4, 4), want);
    assert_eq!(read_back(&mut r, 2, 4, 4), want);
    let flipped = read_back(&mut r, 3, 4, 4);
    assert_eq!((&flipped[..3], &flipped[60..63]), (&green[..3], &red[..3]));
    assert_eq!(flipped[3], 0);
}

#[test]
fn framebuffer_status_changes_and_recreated_names() {
    let Some(mut r) = renderer() else { return };
    r.ctx_create(1, "framebuffer status").unwrap();
    r.resource_create(1, &texture(BGRA, 4, 4)).unwrap();
    r.ctx_attach_resource(1, 1);
    r.submit(1, &cmd(1, 8, &[10, 1, BGRA, 0, 0])).unwrap();

    // Cache an incomplete framebuffer, then switch to an attachment and clear it.
    let mut commands = cmd(5, 0, &[1, 0, 0]);
    commands.extend(cmd(7, 0, &[4, 0, 0, 0, 0, 0, 0, 0]));
    r.submit(1, &commands).unwrap();
    let mut commands = cmd(5, 0, &[1, 0, 10]);
    commands.extend(cmd(7, 0, &[4, 0, 0, 1.0f32.to_bits(), 1.0f32.to_bits(), 0, 0, 0]));
    r.submit(1, &commands).unwrap();
    assert_eq!(read_back(&mut r, 1, 4, 4)[..4], [255, 0, 0, 255]);

    // Drop and recreate the GL name, then use the same framebuffer slot again.
    r.submit(1, &cmd(3, 8, &[10])).unwrap();
    r.resource_unref(1);
    r.resource_create(1, &texture(BGRA, 4, 4)).unwrap();
    r.ctx_attach_resource(1, 1);
    r.submit(1, &cmd(1, 8, &[10, 1, BGRA, 0, 0])).unwrap();
    let mut commands = cmd(5, 0, &[1, 0, 10]);
    commands.extend(cmd(7, 0, &[4, 0, 1.0f32.to_bits(), 0, 1.0f32.to_bits(), 0, 0, 0]));
    r.submit(1, &commands).unwrap();
    assert_eq!(read_back(&mut r, 1, 4, 4)[..4], [0, 255, 0, 255]);
}

#[test]
fn staging_and_command_stream_transfers() {
    let Some(mut r) = renderer() else { return };
    r.ctx_create(1, "test").unwrap();
    let mut mem: Vec<u8> = (0..64).collect();
    let mut staging: Vec<u8> = (100..200).collect();
    r.resource_create(1, &texture(BGRA, 4, 4)).unwrap();
    r.resource_create(2, &buffer(100, 1 << 19)).unwrap();
    r.attach_backing(1, iov(&mut mem)).unwrap();
    r.attach_backing(2, iov(&mut staging)).unwrap();
    r.ctx_attach_resource(1, 1);
    r.ctx_attach_resource(1, 2);
    let mut c = cmd(43, 0, &[1, 0, 0, 0, 0, 0, 0, 0, 4, 4, 1, 0, 1]);
    // First texel from the staging buffer, last row back into it.
    c.extend(cmd(45, 0, &[1, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 2, 8, 0]));
    c.extend(cmd(45, 0, &[1, 0, 0, 0, 0, 0, 3, 0, 4, 1, 1, 2, 32, 2]));
    r.submit(1, &c).unwrap();
    wait(&mut r, 1);
    let image = read_back(&mut r, 1, 4, 4);
    assert_eq!(image[..4], [108, 109, 110, 111]);
    assert_eq!(image[4..], mem[4..]);
    assert_eq!(staging[32..48], mem[48..]);
}

#[test]
fn query_results_reach_the_guest_before_the_fence() {
    let Some(mut r) = renderer() else { return };
    r.ctx_create(1, "test").unwrap();
    let mut mem = vec![0u8; 64];
    r.resource_create(1, &buffer(64, 1 << 17)).unwrap();
    r.attach_backing(1, iov(&mut mem)).unwrap();
    r.ctx_attach_resource(1, 1);
    let mut c = cmd(1, 9, &[5, 2, 16, 1]);
    c.extend(cmd(20, 0, &[5]));
    c.extend(cmd(21, 0, &[5, 1]));
    r.submit(1, &c).unwrap();
    wait(&mut r, 1);
    assert_eq!(mem[16..24], [1, 0, 0, 0, 8, 0, 0, 0]);
    assert_ne!(mem[24..32], [0; 8]);
}

#[test]
fn a_bad_command_loses_the_context_only() {
    let Some(mut r) = renderer() else { return };
    r.ctx_create(1, "bad").unwrap();
    r.ctx_create(2, "good").unwrap();
    assert!(matches!(r.submit(1, &[200]), Err(Error::Command(_))));
    assert!(matches!(r.submit(1, &[0]), Err(Error::ContextLost(1))));
    r.submit(2, &[0]).unwrap();
    r.reset();
    assert!(matches!(r.submit(2, &[0]), Err(Error::NoContext(2))));
    r.ctx_create(1, "again").unwrap();
    r.submit(1, &[0]).unwrap();
}

/// Random commands must neither panic nor crash the driver.
#[test]
fn survives_garbage() {
    let Some(mut r) = renderer() else { return };
    let mut mem = vec![0u8; 4096];
    r.resource_create(1, &texture(BGRA, 16, 16)).unwrap();
    r.resource_create(2, &buffer(4096, 1 << 4)).unwrap();
    r.attach_backing(1, iov(&mut mem)).unwrap();
    let mut x = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 16) as u32
    };
    let sizes = [2, 6, 13, 12, 21, 5, 8, 9, 11, 4, 1, 32, 3, 14, 20, 10];
    r.ctx_create(1, "fuzz").unwrap();
    for i in 0..3000 {
        r.ctx_attach_resource(1, 1);
        r.ctx_attach_resource(1, 2);
        let mut c = Vec::new();
        for _ in 0..4 {
            let n = sizes[next() as usize % sizes.len()];
            let p: Vec<u32> = (0..n).map(|_| if next() % 8 == 0 { next() } else { next() % 5 }).collect();
            c.extend(cmd(next() % 65, next() % 12, &p));
        }
        if r.submit(1, &c).is_err() && i % 4 == 0 {
            r.ctx_destroy(1);
            r.ctx_create(1, "fuzz").unwrap();
        }
    }
}
