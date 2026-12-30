use super::*;
use crate::monitor::timestamp;
use serde_json::{Value, json};
use std::fmt::Write;

/// Repeatable pseudo-random numbers (SplitMix64). A failure names its seed.
struct Dice(u64);

impl Dice {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % limit as u64) as usize
    }

    fn hit(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn of<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

const LABELS: [&str; 6] = [
    "macos",
    "docker",
    "heavy-ram",
    "fast-single-core",
    "group:a",
    "group:b",
];

fn worker(dice: &mut Dice, index: usize) -> Arc<Machine> {
    let labels: Vec<_> = LABELS.into_iter().filter(|_| dice.hit(60)).collect();
    let mut original = json!({
        "name": format!("w{index}"), "ssh": format!("w{index}"), "capabilities": labels,
        "primary": dice.hit(50), "overflow_priority": dice.of(&[0, 0, 0, 1, 20]),
        "max_jobs": dice.of(&[1, 2, 2, 5]), "min_free_disk_gb": 15,
        "min_free_ram_gb": dice.of(&[0, 0, 8]),
    });
    if dice.hit(20) {
        original["busy_cpu_pct"] = dice.of(&[0, 100, 300]).into();
    }
    let policy = dice.below(10);
    if policy < 3 {
        original["fleet_policy"] = [
            json!({"enforce_limits":true}),
            json!({"cpu_limit":70}),
            json!({"mode":"drain"}),
        ][policy]
            .clone();
    }
    Arc::new(Machine {
        config: serde_json::from_value(original.clone()).unwrap(),
        original,
    })
}

/// The part of the worker state that a direct probe can still see after the frame.
#[derive(Clone)]
struct Lasting {
    cores: usize,
    load: f64,
    jobs: Vec<Value>,
}

/// A probe answer that agrees with `lasting` and has random values for everything else.
/// In a calm pool, equal workers without other load often have equal scores.
fn answer(dice: &mut Dice, lasting: &Lasting, calm: bool, query: Option<&Query>) -> String {
    let mut raw = format!(
        "===META===\nCORES={}\nLOAD={:.2} 1 1\nMemTotal: 33554432\nMemAvailable: {}\nDISK=99999999 1 {} 50%\n",
        lasting.cores,
        lasting.load,
        dice.of(&[4 << 20, 16 << 20, 30 << 20]),
        dice.of(&[5 << 20, 40 << 20, 90 << 20, 90 << 20]),
    );
    writeln!(raw, "CPU_SUM={}", dice.of(&[0, 100, 900])).unwrap();
    if let Some(query) = query {
        if !query.affinity_dir.is_empty() && dice.hit(50) {
            raw.push_str("AFFINITY=1\n");
        }
        if !query.image_sets.is_empty() && dice.hit(50) {
            raw.push_str("IMAGES=1\n");
        }
    }
    raw.push_str("===JOBS===\n");
    if !calm && dice.hit(10) {
        raw.push_str("EXCL_LOCK={\"pending\":true}\n");
    }
    for job in &lasting.jobs {
        writeln!(raw, "JOB={job}").unwrap();
    }
    let starting = usize::from(!calm && dice.hit(25));
    writeln!(raw, "STARTING_COUNT={starting}\n===PROCS===").unwrap();
    if !calm && dice.hit(30) {
        let cpu = dice.of(&[20, 90, 700]);
        writeln!(raw, "7 {cpu} 1.0 00:10 cargo cargo test").unwrap();
    }
    raw
}

fn job(dice: &mut Dice, id: usize) -> Value {
    let locks: &[&str] = if dice.hit(20) { &["db"] } else { &[] };
    json!({"id": format!("j{id}"), "label": "j", "started_at": timestamp(),
        "exclusive": dice.hit(10), "locks": locks})
}

fn requirements(dice: &mut Dice) -> Requirements {
    let some = |yes: bool, items: &[&str]| {
        let items = if yes { items } else { &[] };
        items.iter().map(|s| s.to_string()).collect::<Vec<_>>()
    };
    let need = dice.of(&LABELS[..3]);
    Requirements {
        needs: some(dice.hit(30), &[need]),
        groups: some(
            dice.hit(30),
            if dice.hit(50) { &["a", "b"] } else { &["b"] },
        ),
        locks: some(dice.hit(20), &["db"]),
        min_ram_gb: dice.of(&[0.0, 0.0, 0.0, 8.0]),
        fast_single: dice.hit(30),
        exclusive: dice.hit(15),
        ..Default::default()
    }
}

/// A full wait and an early stop must choose the same worker in every pool, whatever the
/// silent workers would have answered. Only the jobs of a fresh frame are taken as facts.
#[test]
fn an_early_stop_never_changes_the_winner() {
    const POOLS: usize = 5_000;
    let (mut chosen, mut early, mut ties) = (0, 0, 0);
    for seed in 0..POOLS {
        let mut dice = Dice(seed as u64);
        let dice = &mut dice;
        let req = requirements(dice);
        let query = Query {
            affinity_dir: if dice.hit(25) { "~/copy" } else { "" }.into(),
            image_sets: if dice.hit(25) {
                vec![vec!["i".into()]]
            } else {
                vec![]
            },
            ..Default::default()
        };
        let count = 1 + dice.below(8);
        let calm = dice.hit(30);
        let settings = dice.0;
        let workers: Vec<_> = (0..count)
            .map(|i| match calm {
                true => worker(&mut Dice(settings), i),
                false => worker(dice, i),
            })
            .collect();
        // `run` leaves out refused workers and catalog rejections. `pick` probes everybody.
        let probed: Vec<Silent> = workers.into_iter().enumerate().collect();
        let mut answers = Vec::new();
        for (index, machine) in &probed {
            let parse = |raw: &str| parse::reading(machine.initial(), machine, raw).unwrap();
            let mut now = Lasting {
                cores: dice.of(&[4, 10, 10, 16]),
                load: dice.of(&[0.0, 0.01, 0.4, 0.4, 2.0, 9.0][..if calm { 2 } else { 6 }]),
                jobs: Vec::new(),
            };
            for id in 0..dice.of(&[0, 0, 0, 1, 1, 2][..if calm { 3 } else { 6 }]) {
                now.jobs.push(job(dice, id));
            }
            let frame = dice.hit(80).then(|| parse(&answer(dice, &now, calm, None)));
            // 49 s without a runnable process leave 44% of the load average.
            now.load *= dice.of(&[0.442, 0.442, 0.7, 1.0, 2.0]);
            if !calm && dice.hit(20) {
                now.jobs.push(job(dice, 9));
            }
            let mut direct = parse(&answer(dice, &now, calm, Some(&query)));
            if dice.hit(10) {
                direct = Reading::new(machine.initial());
                direct.host.error = Some("timeout".into());
            }
            answers.push((*index, frame, direct));
        }
        let hosts = |rows: &[(usize, Reading)]| {
            let mut rows: Vec<_> = rows.iter().map(|(i, r)| (*i, r.host.clone())).collect();
            rows.sort_by_key(|(i, _)| *i);
            rows.into_iter().map(|(_, h)| h).collect::<Vec<_>>()
        };
        let name = |rows: &[HostStatus]| req.pick(rows).ok().map(|h| h.name.clone());
        let all: Vec<_> = answers.iter().map(|(_, _, d)| d.host.clone()).collect();
        let expected = name(&all);

        let mut silent = probed;
        silent.retain(|(_, w)| req.catalog_rejection(&w.config).is_none());
        let (mut rows, mut best) = (Vec::new(), None::<Rank>);
        while !answers.is_empty() {
            let (index, _, reading) = answers.swap_remove(dice.below(answers.len()));
            silent.retain(|(i, _)| *i != index);
            if let Some(new) = rank(&req, index, &reading.host)
                && best.is_none_or(|old| new < old)
            {
                best = Some(new);
            }
            rows.push((index, reading));
            let frame = |i: usize| {
                let (_, frame, _) = answers.iter().find(|(index, ..)| *index == i)?;
                let mut copy = Reading::new(frame.as_ref()?.host.clone());
                copy.host.transport = "daemon".into();
                Some(copy)
            };
            if let Some(best) = best
                && silent
                    .iter()
                    .all(|w| !can_win(best, w, frame(w.0), &query, &req))
            {
                early += usize::from(!answers.is_empty() && !silent.is_empty());
                break;
            }
        }
        assert_eq!(name(&hosts(&rows)), expected, "seed {seed}: {req:?}");
        if let Some(winner) = &expected {
            chosen += 1;
            let score = |h: &HostStatus| {
                Some((req.group_priority(&h.capabilities)?, req.evaluate(h).ok()?))
            };
            let best = all.iter().find(|h| h.name == *winner).and_then(score);
            ties += usize::from(all.iter().filter(|h| score(h) == best).count() > 1);
        }
    }
    // The pools must reach the interesting cases, or the comparison above proves nothing.
    assert!(chosen > POOLS / 2, "{chosen}");
    assert!(early > POOLS / 20, "{early}");
    assert!(ties > POOLS / 100, "{ties}");
}
