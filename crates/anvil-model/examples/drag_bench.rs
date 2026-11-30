//! Times dragging a component in assemblies of 50 or more components, as a user's pointer
//! would: one small move per frame. Run with
//! `cargo run --release -p anvil-model --example drag_bench`.

use anvil_kernel::{v3, Frame, Vec3};
use anvil_model::mates::{self, Alignment, Drag, DragGoal, MateKind, Relation, Side};
use anvil_model::measure::Shape;
use std::time::Instant;

fn rel(
    kind: MateKind,
    alignment: Alignment,
    a: (Option<usize>, Shape),
    b: (Option<usize>, Shape),
) -> Relation {
    Relation {
        kind,
        alignment,
        a: Side { component: a.0, shape: a.1 },
        b: Side { component: b.0, shape: b.1 },
    }
}

fn at(x: f64, y: f64, z: f64) -> Frame {
    Frame { origin: v3(x, y, z), ..Frame::WORLD }
}

/// Drags `component` toward a target that moves `per_frame` each frame for `frames`
/// frames, and prints the time per frame.
fn time(
    name: &str,
    placements: &mut [Frame],
    fixed: &[bool],
    relations: &[Relation],
    component: usize,
    point: Vec3,
    sweep: Vec3,
) {
    let rep = mates::solve(placements, fixed, relations);
    assert!(rep.ok(), "{name}: {rep:?}");
    let begin = Instant::now();
    let Ok(mut drag) = Drag::new(placements, fixed, relations, component) else {
        println!("{name}: cannot drag");
        return;
    };
    let start_ms = begin.elapsed().as_secs_f64() * 1e3;
    let from = placements[component].to_world3(point);
    let frames = 60;
    let mut worst: f64 = 0.0;
    let all = Instant::now();
    for k in 1..=frames {
        let t = k as f64;
        // A pointer sweeping along and across, 1 mm a frame.
        let target = from + sweep * t + v3(0.0, 0.0, 0.5 * (t * 0.2).sin());
        let one = Instant::now();
        drag.to(DragGoal::Move { point, target });
        worst = worst.max(one.elapsed().as_secs_f64() * 1e3);
    }
    let mean = all.elapsed().as_secs_f64() * 1e3 / frames as f64;
    println!(
        "{name}: {} components, {} mates, dragged one has {} freedom(s): start {start_ms:.2} ms, \
         per frame mean {mean:.2} ms, worst {worst:.2} ms ({:.0} frames/s)",
        placements.len(),
        relations.len(),
        drag.freedom(),
        1e3 / mean
    );
}

fn main() {
    let top = |h: f64| Shape::Plane { origin: v3(0.0, 0.0, h), normal: Vec3::Z };
    let bottom = Shape::Plane { origin: Vec3::ZERO, normal: -Vec3::Z };
    let left = Shape::Plane { origin: Vec3::ZERO, normal: -Vec3::X };

    // 1. A plate with 50 pins, each in its own hole (slides and turns), plus the plate.
    {
        let n = 50;
        let mut p = vec![Frame::WORLD];
        let mut rels = Vec::new();
        for i in 0..n {
            let (x, y) = ((i % 10) as f64 * 20.0, (i / 10) as f64 * 20.0);
            p.push(at(x + 0.5, y - 0.3, 2.0));
            let hole = Shape::Cylinder { origin: v3(x, y, 0.0), axis: Vec3::Z, radius: 4.0 };
            let pin = Shape::Cylinder { origin: Vec3::ZERO, axis: Vec3::Z, radius: 4.0 };
            rels.push(rel(MateKind::Concentric, Alignment::Closest, (Some(0), hole), (Some(i + 1), pin)));
        }
        let mut fixed = vec![false; p.len()];
        fixed[0] = true;
        time("pins in a plate", &mut p, &fixed, &rels, 25, v3(4.0, 0.0, 3.0), v3(0.3, 1.0, 0.0));
    }

    // 2. A stack of 50 blocks, each sliding on the one below: all 50 are solved together,
    // and dragging the top one moves the whole stack.
    for n in std::env::args().skip(1).map(|a| a.parse::<usize>().unwrap_or(10)) {
        let mut p = vec![Frame::WORLD];
        let mut rels = Vec::new();
        for i in 0..n {
            p.push(at(0.0, i as f64 * 0.5, 10.0 * (i + 1) as f64 + 0.2));
            rels.push(rel(
                MateKind::Coincident,
                Alignment::AntiAligned,
                (Some(i), top(10.0)),
                (Some(i + 1), bottom),
            ));
            rels.push(rel(MateKind::Coincident, Alignment::Aligned, (Some(i), left), (Some(i + 1), left)));
        }
        let mut fixed = vec![false; p.len()];
        fixed[0] = true;
        time(
            &format!("stack of {n} sliding blocks"),
            &mut p,
            &fixed,
            &rels,
            n,
            v3(5.0, 5.0, 10.0),
            v3(0.3, 1.0, 0.0),
        );
    }

    // 3. A chain of hinged links lying on the base, the first hinged to it: every link
    // moves when the last is dragged, and every step is non-linear.
    for n in std::env::args().skip(1).map(|a| a.parse::<usize>().unwrap_or(10)) {
        let hole = Shape::Cylinder { origin: Vec3::ZERO, axis: Vec3::Z, radius: 2.0 };
        let pin = Shape::Cylinder { origin: v3(20.0, 0.0, 0.0), axis: Vec3::Z, radius: 2.0 };
        let face = Shape::Plane { origin: Vec3::ZERO, normal: -Vec3::Z };
        let floor = Shape::Plane { origin: Vec3::ZERO, normal: Vec3::Z };
        let mut p = vec![Frame::WORLD];
        let mut rels = Vec::new();
        for i in 0..n {
            // Zigzag a little, so that the chain is not straight (a straight chain pulled
            // along its length is at a dead point).
            let y = if i % 2 == 0 { 0.0 } else { 3.0 };
            p.push(at(20.0 * i as f64, y, 0.0));
            let (a, b) = if i == 0 { (Some(0), hole) } else { (Some(i), pin) };
            rels.push(rel(MateKind::Concentric, Alignment::Closest, (a, b), (Some(i + 1), hole)));
            rels.push(rel(
                MateKind::Coincident,
                Alignment::AntiAligned,
                (Some(0), floor),
                (Some(i + 1), face),
            ));
        }
        let mut fixed = vec![false; p.len()];
        fixed[0] = true;
        time(
            &format!("chain of {n} hinged links"),
            &mut p,
            &fixed,
            &rels,
            n,
            v3(20.0, 0.0, 0.0),
            v3(-1.0, 1.0, 0.0),
        );
    }
}
