//! From a part to certified G-code: recognise features, plan operations, build the tool
//! path, write it with each bundled post, and certify the program text with the verifier
//! and the simulator.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use anvil_cam::job::{Job, Setup, Stock, build_setup, plan_operations};
use anvil_cam::post::{PostDefinition, ProgramSettings, bundled, generate};
use anvil_cam::safety::{SimInputs, certify};
use anvil_cam::sim::HeightField;
use anvil_cam::tool::{Tool, ToolLibrary};
use anvil_cam::verify::VerifyOptions;
use anvil_kernel::build::{block, cylinder};
use anvil_kernel::{Solid, v2, v3};
use anvil_model::material::Material;

/// 80 x 60 x 20 block with a 40 x 30 pocket 10 deep around a 10 x 10 island, and a 6 mm
/// through hole.
fn part() -> Solid {
    let base = block(v3(0.0, 0.0, 0.0), v3(80.0, 60.0, 20.0), 1).unwrap();
    let pocket = block(v3(20.0, 15.0, 10.0), v3(60.0, 45.0, 25.0), 2).unwrap();
    let island = block(v3(35.0, 25.0, 10.0), v3(45.0, 35.0, 20.0), 3).unwrap();
    let through = cylinder(v3(10.0, 10.0, -5.0), 3.0, 30.0, 4).unwrap();
    base.subtract(&pocket).union(&island).subtract(&through)
}

fn job() -> Job {
    let mut tools = ToolLibrary::default();
    tools.add(Tool::flat_end_mill(1, 16.0, 3)).unwrap();
    tools.add(Tool::flat_end_mill(2, 8.0, 3)).unwrap();
    tools.add(Tool::drill(3, 6.0)).unwrap();
    tools.add(Tool::flat_end_mill(4, 6.0, 3)).unwrap();
    let material = Material::library().into_iter().find(|m| m.name.contains("6061")).unwrap();
    // The slowest spindle among the bundled posts (the FADAL, 10,000 rpm), so every post can run it.
    Job { tools, material, max_rpm: 10_000.0, setups: Vec::new() }
}

#[test]
fn part_to_certified_programs() {
    let part = part();
    let mut job = job();
    let stock = Stock { min: v3(0.0, 0.0, 0.0), max: v3(80.0, 60.0, 22.0) };
    let (ops, rec) = plan_operations(&job, &part, &stock, 30.0).unwrap();
    let names: Vec<&str> = ops.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["face", "pocket 1 clearing", "pocket 1 walls", "drill 6.00 mm"], "{rec:?}");
    let setup = Setup {
        name: "top".into(),
        work_offset: 1,
        origin: v3(0.0, 0.0, 0.0),
        stock,
        safe_z: 30.0,
        operations: ops,
    };
    job.setups.push(setup.clone());
    let out = build_setup(&job, &setup).unwrap();
    assert_eq!(out.tool_sequence, vec![1, 4, 3]);
    let (_, rep) = &out.adaptive_reports[0];
    // Under 0.5 % of the pocket left for the wall finishing pass to take.
    assert!(rep.remaining_reachable_area < 0.005 * (40.0 * 30.0 - 100.0), "{rep:?}");

    // Stock and finished part as height fields in program coordinates.
    let cell = 0.25;
    let stock_f = HeightField::block(v2(0.0, 0.0), v2(80.0, 60.0), 22.0, cell, 20.0).unwrap();
    let part_f = HeightField::from_solid(&part, &stock_f);

    for (name, text) in bundled() {
        let post = PostDefinition::from_toml(text).unwrap();
        let program = generate(&post, &out.toolpath, &ProgramSettings::default()).unwrap();
        let m = &post.machine;
        let opts = VerifyOptions {
            work_offset: v3((m.x[0] + m.x[1]) * 0.5 - 40.0, (m.y[0] + m.y[1]) * 0.5 - 30.0, m.z[1] - 40.0),
            start: None,
        };
        let cert = certify(
            &program.text,
            &post,
            &opts,
            &job.tools,
            &out.tool_sequence,
            &SimInputs { stock: &stock_f, part: Some(&part_f), tol: 0.02 },
        )
        .unwrap();
        assert!(
            cert.safe,
            "{name}: {:?}\n{:?}",
            cert.reasons,
            cert.verify.errors().take(5).collect::<Vec<_>>()
        );
        assert_eq!(cert.simulations.len(), 3, "{name}");
        // The same program with its first cutting move made a rapid is valid G-code but
        // drives the tool through material at rapid rate: the simulator must catch it.
        if name.starts_with("fanuc") {
            let pos = program.text.find("\nN").and_then(|_| {
                program
                    .text
                    .match_indices(" G1 X")
                    .map(|(i, _)| i)
                    .find(|&i| program.text[..i].contains("POCKET 1 CLEARING"))
            });
            let i = pos.expect("a cutting move in the pocket");
            let mut bad = program.text.clone();
            bad.replace_range(i..i + 3, " G0");
            let cert = certify(
                &bad,
                &post,
                &opts,
                &job.tools,
                &out.tool_sequence,
                &SimInputs { stock: &stock_f, part: Some(&part_f), tol: 0.02 },
            )
            .unwrap();
            assert!(cert.verify.passed());
            assert!(!cert.safe);
            assert!(
                cert.reasons.iter().any(|r| r.contains("rapid move through material")),
                "{:?}",
                cert.reasons
            );
        }
    }
}

#[test]
fn flat_bottomed_blind_hole_is_reported_as_a_gouge() {
    // A drill cannot make a flat bottom: the simulator says so.
    let base = block(v3(0.0, 0.0, 0.0), v3(40.0, 40.0, 20.0), 1).unwrap();
    let blind = cylinder(v3(20.0, 20.0, 10.0), 3.0, 15.0, 2).unwrap();
    let part = base.subtract(&blind);
    let job = job();
    let stock = Stock { min: v3(0.0, 0.0, 0.0), max: v3(40.0, 40.0, 20.0) };
    let (ops, _) = plan_operations(&job, &part, &stock, 30.0).unwrap();
    let setup = Setup {
        name: "top".into(),
        work_offset: 1,
        origin: v3(0.0, 0.0, 0.0),
        stock,
        safe_z: 30.0,
        operations: ops,
    };
    let out = build_setup(&job, &setup).unwrap();
    let post = PostDefinition::from_toml(bundled()[1].1).unwrap();
    let program = generate(&post, &out.toolpath, &ProgramSettings::default()).unwrap();
    let stock_f = HeightField::block(v2(0.0, 0.0), v2(40.0, 40.0), 20.0, 0.25, 10.0).unwrap();
    let part_f = HeightField::from_solid(&part, &stock_f);
    let opts = VerifyOptions { work_offset: v3(100.0, 100.0, -100.0), start: None };
    let cert = certify(
        &program.text,
        &post,
        &opts,
        &job.tools,
        &out.tool_sequence,
        &SimInputs { stock: &stock_f, part: Some(&part_f), tol: 0.02 },
    )
    .unwrap();
    assert!(cert.verify.passed());
    assert!(!cert.safe);
    assert!(cert.reasons.iter().any(|r| r.contains("gouge")), "{:?}", cert.reasons);
}

/// 80 x 40 x 20 block with a closed keyway cut from the top: 9.5 wide, round ends 50
/// apart along X at Y20, 7 deep.
fn keyway_part() -> Solid {
    let base = block(v3(0.0, 0.0, 0.0), v3(80.0, 40.0, 20.0), 1).unwrap();
    let mid = block(v3(15.0, 15.25, 13.0), v3(65.0, 24.75, 25.0), 2).unwrap();
    let a = cylinder(v3(15.0, 20.0, 13.0), 4.75, 12.0, 3).unwrap();
    let b = cylinder(v3(65.0, 20.0, 13.0), 4.75, 12.0, 4).unwrap();
    base.subtract(&mid.union(&a).union(&b))
}

#[test]
fn a_keyway_as_wide_as_an_end_mill_is_ramped_along_with_it() {
    use anvil_cam::job::Operation;
    use anvil_cam::sim::{SimFindingKind, simulate};
    let part = keyway_part();
    let mut tools = ToolLibrary::default();
    tools.add(Tool::flat_end_mill(1, 16.0, 3)).unwrap();
    tools.add(Tool::flat_end_mill(2, 9.5, 3)).unwrap();
    let material = Material::library().into_iter().find(|m| m.name.contains("304")).unwrap();
    let job = Job { tools, material, max_rpm: 10_000.0, setups: Vec::new() };
    let stock = Stock { min: v3(0.0, 0.0, 0.0), max: v3(80.0, 40.0, 20.0) };
    let (ops, rec) = plan_operations(&job, &part, &stock, 30.0).unwrap();
    let names: Vec<&str> = ops.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["slot 1"], "{rec:?}");
    assert_eq!(ops[0].tool, 2);
    let Operation::Slot { a, b, params } = &ops[0].operation else { panic!("{:?}", ops[0]) };
    let ends = [(a.x, a.y), (b.x, b.y)];
    for want in [(15.0, 20.0), (65.0, 20.0)] {
        assert!(ends.iter().any(|e| (e.0 - want.0).abs() < 1e-6 && (e.1 - want.1).abs() < 1e-6), "{ends:?}");
    }
    assert!((params.top - 20.0).abs() < 1e-9 && (params.bottom - 13.0).abs() < 1e-9);

    // Cut it: the whole keyway comes down to its floor, nothing else is touched.
    let setup = Setup {
        name: "top".into(),
        work_offset: 1,
        origin: v3(0.0, 0.0, 0.0),
        stock,
        safe_z: 30.0,
        operations: ops,
    };
    let out = build_setup(&job, &setup).unwrap();
    let mut stock_f = HeightField::block(v2(0.0, 0.0), v2(80.0, 40.0), 20.0, 0.25, 5.0).unwrap();
    // The finished part from the exact outline (the solid's round ends are faceted).
    let mut part_f = stock_f.clone();
    let mut slot_cells = 0usize;
    for j in 0..part_f.ny {
        for i in 0..part_f.nx {
            let c = part_f.center(i, j);
            let t = c.x.clamp(15.0, 65.0);
            if (c - v2(t, 20.0)).length() <= 4.75 {
                part_f.z[j * part_f.nx + i] = 13.0;
                slot_cells += 1;
            }
        }
    }
    let rep = simulate(&out.toolpath, job.tools.get(2).unwrap(), &mut stock_f, Some(&part_f), 0.02).unwrap();
    assert_eq!(rep.count(SimFindingKind::Gouge), 0, "{:?}", rep.findings);
    assert!(rep.is_clean(), "{:?}", rep.findings);
    // The simulator places the tool every half cell, so a cell at the very side of the
    // slot can be reached only on a ramp leg, a few hundredths above the floor.
    assert!(rep.max_stock_left < 0.05, "{}", rep.max_stock_left);
    let expected = slot_cells as f64 * 0.25 * 0.25 * 7.0;
    assert!((rep.removed_volume - expected).abs() < 0.001 * expected, "{} {}", rep.removed_volume, expected);

    // Without an end mill of the keyway's width it is cleared like any pocket.
    let mut tools = ToolLibrary::default();
    tools.add(Tool::flat_end_mill(1, 16.0, 3)).unwrap();
    tools.add(Tool::flat_end_mill(4, 4.0, 3)).unwrap();
    let job = Job { tools, ..job };
    let (ops, _) = plan_operations(&job, &part, &stock, 30.0).unwrap();
    let names: Vec<&str> = ops.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["pocket 1 clearing", "pocket 1 walls"]);
}

#[test]
fn a_hole_without_a_drill_of_its_size_is_drilled_undersize_and_noted() {
    // A 0.51 in (12.954 mm) through hole in a 2 in tall block; the library has a 1/2 in
    // (12.7 mm) drill, 0.254 mm under.
    let base = block(v3(0.0, 0.0, 0.0), v3(60.0, 40.0, 50.8), 1).unwrap();
    let hole = cylinder(v3(30.0, 20.0, -5.0), 6.477, 60.0, 2).unwrap();
    let part = base.subtract(&hole);
    let mut tools = ToolLibrary::default();
    tools.add(Tool::drill(3, 12.7)).unwrap();
    tools.add(Tool::drill(4, 6.0)).unwrap();
    let material = Material::library().into_iter().find(|m| m.name.contains("304")).unwrap();
    let job = Job { tools, material, max_rpm: 10_000.0, setups: Vec::new() };
    let stock = Stock { min: v3(0.0, 0.0, 0.0), max: v3(60.0, 40.0, 50.8) };
    let (ops, rec) = plan_operations(&job, &part, &stock, 60.0).unwrap();
    assert_eq!(ops.len(), 1, "{ops:?}");
    assert_eq!(ops[0].tool, 3);
    assert!(rec.notes.iter().any(|n| n.contains("0.254 mm undersize")), "{:?}", rec.notes);
    let setup = Setup {
        name: "top".into(),
        work_offset: 1,
        origin: v3(0.0, 0.0, 0.0),
        stock,
        safe_z: 60.0,
        operations: ops,
    };
    let out = build_setup(&job, &setup).unwrap();
    let cycle = out
        .toolpath
        .items
        .iter()
        .find_map(|it| if let anvil_cam::toolpath::Item::Cycle(c) = it { Some(c.clone()) } else { None })
        .unwrap();
    assert_eq!(cycle.points.len(), 1);
    assert!((cycle.z - (-job.tools.get(3).unwrap().point_length() - 1.0)).abs() < 1e-9, "{}", cycle.z);
    // 304 stainless, 4 diameters deep: full-retract pecks of a quarter diameter (#258).
    assert_eq!(cycle.kind, anvil_cam::toolpath::CycleKind::Peck { peck: 3.175 });
    let fadal = bundled().into_iter().find(|(n, _)| n.starts_with("fadal")).unwrap().1;
    let program =
        generate(&PostDefinition::from_toml(fadal).unwrap(), &out.toolpath, &ProgramSettings::default())
            .unwrap();
    let g83 = program.text.lines().find(|l| l.contains("G83")).expect("a G83 cycle");
    assert!(g83.contains(" Q0.1250 "), "{g83}");

    // With only drills far from its size, the hole is left undrilled and the notes say so.
    let mut tools = ToolLibrary::default();
    tools.add(Tool::drill(4, 6.0)).unwrap();
    tools.add(Tool::drill(5, 13.5)).unwrap();
    let job = Job { tools, ..job };
    let (ops, rec) = plan_operations(&job, &part, &stock, 60.0).unwrap();
    assert!(ops.is_empty(), "{ops:?}");
    assert!(rec.notes.iter().any(|n| n.contains("left undrilled")), "{:?}", rec.notes);
}

#[test]
fn holes_are_spotted_before_drilling_when_the_library_has_a_spot_drill() {
    // #257: the 6 mm through hole of `part()` without its pockets, with a 10 mm 90 degree
    // spot drill in the library.
    let base = block(v3(0.0, 0.0, 0.0), v3(80.0, 60.0, 20.0), 1).unwrap();
    let part = base.subtract(&cylinder(v3(10.0, 10.0, -5.0), 3.0, 30.0, 4).unwrap());
    let mut job = job();
    job.tools.add(Tool::spot_drill(5, 10.0)).unwrap();
    let stock = Stock { min: v3(0.0, 0.0, 0.0), max: v3(80.0, 60.0, 20.0) };
    let (ops, rec) = plan_operations(&job, &part, &stock, 30.0).unwrap();
    let names: Vec<&str> = ops.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["spot 6.00 mm", "drill 6.00 mm"], "{rec:?}");
    assert_eq!((ops[0].tool, ops[1].tool), (5, 3));
    assert!(!rec.notes.iter().any(|n| n.contains("spot")), "{:?}", rec.notes);
    let setup = Setup {
        name: "top".into(),
        work_offset: 1,
        origin: v3(0.0, 0.0, 0.0),
        stock,
        safe_z: 30.0,
        operations: ops,
    };
    let out = build_setup(&job, &setup).unwrap();
    assert_eq!(out.tool_sequence, vec![5, 3]);
    // A 5.4 mm cone (nine tenths of the drill) with a 90 degree point is 2.7 mm deep.
    let spot = out
        .toolpath
        .items
        .iter()
        .find_map(|it| if let anvil_cam::toolpath::Item::Cycle(c) = it { Some(c.clone()) } else { None })
        .unwrap();
    assert_eq!(spot.kind, anvil_cam::toolpath::CycleKind::Drill);
    assert!((spot.z - (20.0 - 2.7)).abs() < 1e-9, "{}", spot.z);

    // The spot cuts nothing the part keeps: every bundled post's program certifies.
    let stock_f = HeightField::block(v2(0.0, 0.0), v2(80.0, 60.0), 20.0, 0.25, 20.0).unwrap();
    let part_f = HeightField::from_solid(&part, &stock_f);
    for (name, text) in bundled() {
        let post = PostDefinition::from_toml(text).unwrap();
        let program = generate(&post, &out.toolpath, &ProgramSettings::default()).unwrap();
        let m = &post.machine;
        let opts = VerifyOptions {
            work_offset: v3((m.x[0] + m.x[1]) * 0.5 - 40.0, (m.y[0] + m.y[1]) * 0.5 - 30.0, m.z[1] - 40.0),
            start: None,
        };
        let cert = certify(
            &program.text,
            &post,
            &opts,
            &job.tools,
            &out.tool_sequence,
            &SimInputs { stock: &stock_f, part: Some(&part_f), tol: 0.02 },
        )
        .unwrap();
        assert!(cert.safe, "{name}: {:?}", cert.reasons);
    }

    // Without a spot drill the holes are drilled straight away, and the notes say so.
    let (ops, rec) = plan_operations(&self::job(), &part, &stock, 30.0).unwrap();
    assert_eq!(ops.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["drill 6.00 mm"]);
    assert!(rec.notes.iter().any(|n| n.contains("no spot drill")), "{:?}", rec.notes);
}

#[test]
fn a_spot_is_made_smaller_to_stay_inside_a_shallow_hole() {
    // A 6 mm blind hole 1.5 mm deep: the usual 5.4 mm, 2.7 mm deep cone would go under its
    // floor, so the plan spots it to a 3 mm cone, 1.5 mm deep.
    let base = block(v3(0.0, 0.0, 0.0), v3(80.0, 60.0, 20.0), 1).unwrap();
    let part = base.subtract(&cylinder(v3(10.0, 10.0, 18.5), 3.0, 10.0, 4).unwrap());
    let mut job = job();
    job.tools.add(Tool::spot_drill(5, 10.0)).unwrap();
    let stock = Stock { min: v3(0.0, 0.0, 0.0), max: v3(80.0, 60.0, 20.0) };
    let (ops, rec) = plan_operations(&job, &part, &stock, 30.0).unwrap();
    let Some(anvil_cam::job::Operation::Spot { params, .. }) = ops.first().map(|o| &o.operation) else {
        panic!("{ops:?} {rec:?}")
    };
    assert!((params.diameter - 3.0).abs() < 1e-9, "{}", params.diameter);
    let setup = Setup {
        name: "top".into(),
        work_offset: 1,
        origin: v3(0.0, 0.0, 0.0),
        stock,
        safe_z: 30.0,
        operations: ops,
    };
    build_setup(&job, &setup).unwrap();
}
