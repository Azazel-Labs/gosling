use compare::*;

const N: usize = 100003;
const STEPS: usize = 300;
const DT: f32 = 1.0 / 1024.0;
const GRAVITY: f32 = 9.8125;
const BOX: f32 = 10.0;
const DAMP: f32 = 0.75;

#[derive(Clone)]
struct Particle {
    pos: Vec3,
    vel: Vec3,
}

fn bounce(pos: &mut f32, vel: &mut f32, wall: f32) {
    *pos = 2.0 * wall - *pos;
    *vel = -*vel * DAMP;
}

fn step(p: &mut Particle) {
    p.vel.y -= GRAVITY * DT;
    p.pos = p.pos + p.vel * DT;
    if p.pos.x < -BOX {
        bounce(&mut p.pos.x, &mut p.vel.x, -BOX);
    } else if p.pos.x > BOX {
        bounce(&mut p.pos.x, &mut p.vel.x, BOX);
    }
    if p.pos.y < -BOX {
        bounce(&mut p.pos.y, &mut p.vel.y, -BOX);
    }
    if p.pos.z < -BOX {
        bounce(&mut p.pos.z, &mut p.vel.z, -BOX);
    } else if p.pos.z > BOX {
        bounce(&mut p.pos.z, &mut p.vel.z, BOX);
    }
}

fn main() {
    let mut rng = Rng::new();
    let mut point = |size: f32| {
        vec3(size * rng.f32() - size / 2.0, size * rng.f32() - size / 2.0, size * rng.f32() - size / 2.0)
    };
    let input: Vec<Particle> = (0..N).map(|_| Particle { pos: point(20.0), vel: point(40.0) }).collect();
    let ps = best_of(
        || input.clone(),
        |ps| (0..STEPS).for_each(|_| ps.iter_mut().for_each(step)),
    );
    checksum(ps.iter().flat_map(|p| [p.pos.x, p.pos.y, p.pos.z, p.vel.x, p.vel.y, p.vel.z]).map(f32::to_bits));
}
