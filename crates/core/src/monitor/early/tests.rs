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
    let policy = dice.below(12);
    if policy < 5 {
        let hour = |add| (chrono::Local::now() + chrono::Duration::hours(add)).format("%H:%M");
        original["fleet_policy"] = [
            json!({"enforce_limits":true}),
            json!({"cpu_limit":70}),
            json!({"mode":"drain"}),
            // These two can end while a selection waits.
            json!({"mode":"drain","until":timestamp() + 3600}),
            json!({"hours":format!("{}-{}", hour(2), hour(3))}),
        ][policy]
            .clone();
    }
    Arc::new(Machine {
        config: serde_json::from_value(original.clone()).unwrap(),
        original,
    })
}

/// The worker when a temporary policy has ended.
fn reopened(worker: &Machine) -> Machine {
    let mut config = worker.config.clone();
    if config.fleet_policy.until.is_some() || config.fleet_policy.hours.is_some() {
        config.fleet_policy = Default::default();
    }
    Machine {
        config,
        original: worker.original.clone(),
    }
}

/// Any answer that a direct probe of a worker can give.
/// In a calm pool, equal workers without other load often have equal scores.
fn answer(dice: &mut Dice, calm: bool, query: &Query) -> String {
    let load = dice.of(&[0.0, 0.01, 0.4, 0.4, 2.0, 9.0][..if calm { 2 } else { 6 }]);
    let mut raw = format!(
        "===META===\nCORES={}\nLOAD={load:.2} 1 1\nMemTotal: 33554432\nMemAvailable: {}\nDISK=99999999 1 {} 50%\n",
        dice.of(&[4, 10, 10, 16]),
        dice.of(&[4 << 20, 16 << 20, 30 << 20]),
        dice.of(&[5 << 20, 40 << 20, 90 << 20, 90 << 20]),
    );
    writeln!(raw, "CPU_SUM={}", dice.of(&[0, 100, 900])).unwrap();
    if !query.affinity_dir.is_empty() && dice.hit(50) {
        raw.push_str("AFFINITY=1\n");
    }
    if !query.image_sets.is_empty() && dice.hit(50) {
        raw.push_str("IMAGES=1\n");
    }
    raw.push_str("===JOBS===\n");
    if !calm && dice.hit(10) {
        raw.push_str("EXCL_LOCK={\"pending\":true}\n");
    }
    for id in 0..dice.of(&[0, 0, 0, 1, 1, 2][..if calm { 3 } else { 6 }]) {
        writeln!(raw, "JOB={}", job(dice, id)).unwrap();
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
/// silent workers would have answered, also after the end of a temporary policy.
#[test]
fn an_early_stop_never_changes_the_winner() {
    const POOLS: usize = 5_000;
    let (mut chosen, mut early, mut ties, mut reopen) = (0, 0, 0, 0);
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
        let mut answers: Vec<_> = (0..count)
            .map(|index| {
                let later = reopened(&workers[index]);
                let machine = if dice.hit(50) {
                    &later
                } else {
                    &*workers[index]
                };
                let raw = answer(dice, calm, &query);
                let mut direct = parse::reading(machine.initial(), machine, &raw).unwrap();
                if dice.hit(10) {
                    direct = Reading::new(machine.initial());
                    direct.host.error = Some("timeout".into());
                }
                (index, direct)
            })
            .collect();
        let name = |rows: &[HostStatus]| req.pick(rows).ok().map(|h| h.name.clone());
        let all: Vec<_> = answers.iter().map(|(_, r)| r.host.clone()).collect();
        let expected = name(&all);

        let shown = dice
            .hit(10)
            .then(|| workers[dice.below(count)].config.name.clone());
        let mut race = Race::new(&workers, &query, &req, shown.as_deref());
        // Equal workers can all win. None of them loses its shared SSH connection.
        if calm && shown.is_none() && race.best_cases[0].is_some() {
            assert_eq!(race.optional, vec![false; count], "seed {seed}");
        }
        let mut rows = Vec::new();
        while !race.over() && !answers.is_empty() {
            let (index, reading) = answers.swap_remove(dice.below(answers.len()));
            race.answered(index, rank(&req, &reading.host));
            rows.push((index, reading));
        }
        let rows: Vec<_> = in_order(rows).into_iter().map(|r| r.host).collect();
        assert_eq!(name(&rows), expected, "seed {seed}: {req:?}");
        if !answers.is_empty() {
            early += 1;
            assert!(
                shown.is_none_or(|w| rows.iter().any(|h| h.name == w)),
                "seed {seed}"
            );
        }
        if let Some(winner) = &expected {
            chosen += 1;
            let index = workers
                .iter()
                .position(|w| w.config.name == *winner)
                .unwrap();
            reopen += usize::from(workers[index].config.fleet_policy.blocked().is_some());
            let best = rank(&req, &all[index]);
            ties += usize::from(all.iter().filter(|h| rank(&req, h) == best).count() > 1);
        }
    }
    // The pools must reach the interesting cases, or the comparison above proves nothing.
    assert!(chosen > POOLS / 2, "{chosen}");
    assert!(early > POOLS / 20, "{early}");
    assert!(ties > POOLS / 100, "{ties}");
    assert!(reopen > POOLS / 100, "{reopen}");
}

/// Equal scores go by the place in the catalog, so the first worker can still win a tie.
#[test]
fn a_possible_tie_with_an_earlier_worker_is_not_over() {
    let workers = [1, 1, 0].map(|priority| {
        let original = json!({"name":format!("w{priority}"),"overflow_priority":priority});
        Arc::new(Machine {
            config: serde_json::from_value(original.clone()).unwrap(),
            original,
        })
    });
    let mut race = Race::new(&workers, &Query::default(), &Requirements::default(), None);
    assert_eq!(race.optional, [true, true, false]);
    race.answered(2, None);
    race.answered(1, race.best_cases[1]);
    assert!(!race.over());
    race.answered(0, race.best_cases[0]);
    assert!(race.over());
}
