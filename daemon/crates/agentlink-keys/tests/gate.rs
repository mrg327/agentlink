use agentlink_keys::eval::{eval_strokes, eval_taps, eval_taps_on_keys};
use agentlink_keys::synth::{synth_stroke, synth_taps, synth_taps_within, Rng, SynthParams};
use agentlink_keys::{
    pack_points, unpack_points, Context, Decoder, Layout, Lexicon, Literal, Point,
};

fn decoder() -> Decoder {
    Decoder::new(Layout::stopwatch_qwerty(), Lexicon::english())
}

fn stroke(dec: &Decoder, word: &str, seed: u64) -> Vec<Point> {
    let mut rng = Rng::new(seed);
    synth_stroke(dec.layout(), word, &mut rng, &SynthParams::default()).unwrap()
}

#[test]
fn accuracy_gate_on_common_words() {
    let lex = Lexicon::english();
    // every 7th of the top 2000: 286 words
    let words: Vec<String> = lex
        .top_words(2000)
        .iter()
        .step_by(7)
        .map(|w| w.to_string())
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let dec = Decoder::new(Layout::stopwatch_qwerty(), lex);
    let sp = SynthParams::default();
    let r = eval_strokes(&dec, &words, 3, &sp);
    println!(
        "strokes: n={} top1 {:.1}% top4 {:.1}% mean {:.2} ms max {:.2} ms",
        r.n,
        r.top1_pct(),
        r.top4_pct(),
        r.mean_ms,
        r.max_ms
    );
    assert!(r.top4_pct() >= 90.0, "top4 {}", r.top4_pct());
    assert!(r.top1_pct() >= 70.0, "top1 {}", r.top1_pct());

    // Taps that land on their keys spell what was tapped (issue 20261207-ef75): the word.
    let t = eval_taps_on_keys(&dec, &words, 3, &sp);
    assert!(t.top1_pct() >= 99.0, "tap on keys top1 {}", t.top1_pct());
    // Sloppy taps (0.3 key widths per axis) land on a neighbour's key in about one word in two.
    // Typed as tapped, unless it was the edge next to the key meant and the word is much likelier;
    // the word meant stays in the strip.
    let t = eval_taps(&dec, &words, 3, &sp);
    assert!(t.top4_pct() >= 95.0, "tap top4 {}", t.top4_pct());
    assert!(t.top1_pct() >= 55.0, "tap top1 {}", t.top1_pct());
}

/// CPU time of the calling thread, so time-slicing with other processes does not count.
#[cfg(unix)]
#[expect(
    unsafe_code,
    reason = "clock_gettime(2) has no safe std equivalent for thread CPU time"
)]
fn thread_cpu_ms() -> f64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
    assert_eq!(rc, 0, "clock_gettime");
    ts.tv_sec as f64 * 1000.0 + ts.tv_nsec as f64 / 1e6
}

#[cfg(not(unix))]
fn thread_cpu_ms() -> f64 {
    use std::sync::OnceLock;
    static T0: OnceLock<std::time::Instant> = OnceLock::new();
    T0.get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64()
        * 1000.0
}

/// Kept apart from the accuracy gate, which is deterministic: wall-clock latency depends on
/// machine load (issue 20261111-5617), so this measures thread CPU time and takes the best of a
/// few runs per word to drop cache and frequency noise.
#[test]
fn stroke_latency_budget() {
    let lex = Lexicon::english();
    let words: Vec<String> = lex
        .top_words(2000)
        .iter()
        .step_by(7)
        .map(|w| w.to_string())
        .collect();
    let dec = Decoder::new(Layout::stopwatch_qwerty(), lex);
    let mut worst = (0.0f64, String::new());
    for (i, w) in words.iter().enumerate() {
        let mut rng = Rng::new(i as u64);
        let Some(s) = synth_stroke(dec.layout(), w, &mut rng, &SynthParams::default()) else {
            continue;
        };
        let best = (0..3)
            .map(|_| {
                let t0 = thread_cpu_ms();
                std::hint::black_box(dec.decode_stroke(&s, 4));
                thread_cpu_ms() - t0
            })
            .fold(f64::MAX, f64::min);
        if best > worst.0 {
            worst = (best, w.clone());
        }
    }
    println!("stroke latency: worst {:.2} ms CPU ({})", worst.0, worst.1);
    // unoptimised builds are an order of magnitude slower than the 20 ms release target
    assert!(worst.0 < 200.0, "{:.2} ms CPU on {:?}", worst.0, worst.1);
}

#[test]
fn context_words_win_and_identifiers_surface() {
    let mut dec = decoder();
    dec.set_context(&Context {
        text: vec!["Should I flash check_dram.py now?".into()],
        prev_word: None,
    });
    for seed in 0..5 {
        let c = dec.decode_stroke(&stroke(&dec, "flash", seed), 4);
        assert_eq!(c[0].word, "flash", "seed {seed}: {c:?}");
        let c = dec.decode_stroke(&stroke(&dec, "dram", seed), 4);
        assert!(
            c.iter()
                .any(|c| c.word == "dram" || c.word == "check_dram.py"),
            "seed {seed}: {c:?}"
        );
    }
    // the letter skeleton of the whole identifier gives it back with its case and punctuation
    let c = dec.decode_stroke(&stroke(&dec, "checkdrampy", 1), 4);
    assert!(c.iter().any(|c| c.word == "check_dram.py"), "{c:?}");
    // a part swiped alone offers the identifier as an expansion
    let c = dec.decode_stroke(&stroke(&dec, "check", 2), 4);
    assert!(c.iter().any(|c| c.word == "check_dram.py"), "{c:?}");
}

#[test]
fn camel_case_and_flags_keep_case() {
    let mut dec = decoder();
    dec.set_context(&Context {
        text: vec!["run ctest --output-on-failure in CamelCaseName".into()],
        prev_word: None,
    });
    let c = dec.decode_stroke(&stroke(&dec, "outputonfailure", 4), 4);
    assert!(c.iter().any(|c| c.word == "--output-on-failure"), "{c:?}");
    let c = dec.decode_stroke(&stroke(&dec, "camelcasename", 4), 4);
    assert!(c.iter().any(|c| c.word == "CamelCaseName"), "{c:?}");
}

#[test]
fn bigram_context_breaks_ties() {
    let mut dec = decoder();
    // "kind" and "mind" are neighbours on the keyboard
    dec.set_context(&Context {
        text: vec!["never mind the build".into()],
        prev_word: Some("never".into()),
    });
    let c = dec.decode_stroke(&stroke(&dec, "mind", 9), 4);
    assert_eq!(c[0].word, "mind", "{c:?}");
}

#[test]
fn tap_policy() {
    let dec = decoder();
    let mut rng = Rng::new(1);
    let sp = SynthParams {
        tap_sigma: 0.05,
        ..SynthParams::default()
    };
    // exact taps on a known word: literal first
    let taps = synth_taps(dec.layout(), "the", &mut rng, &sp).unwrap();
    assert_eq!(dec.decode_taps(&taps, 4)[0].word, "the");
    // exact taps on a non-word: spelled as tapped, the correction right behind
    let taps = synth_taps(dec.layout(), "thr", &mut rng, &sp).unwrap();
    let c = dec.decode_taps(&taps, 4);
    assert_eq!(c[0].word, "thr", "{c:?}");
    assert_eq!(c[1].word, "the", "{c:?}");
    // a single tap is one letter
    let taps = synth_taps(dec.layout(), "a", &mut rng, &sp).unwrap();
    assert_eq!(dec.decode_taps(&taps, 4)[0].word, "a");
    // a short wiggle is a tap too
    let wiggle = [
        Point {
            x: 73,
            y: 238,
            t_ms: 0,
        },
        Point {
            x: 78,
            y: 241,
            t_ms: 33,
        },
    ];
    assert!(Decoder::is_tap(&wiggle));
    assert_eq!(dec.decode_stroke(&wiggle, 4)[0].word, "a");
}

#[test]
fn packed_forms_round_trip() {
    let l = Layout::stopwatch_qwerty();
    let l2 = Layout::from_packed(&l.to_packed()).unwrap();
    assert_eq!(l.keys(), l2.keys());
    assert!(Layout::from_packed(&[0; 11]).is_err());
    assert_eq!(l.key_at(40, 180).unwrap().cp, 'q' as u32);
    assert_eq!(l.key_at(200, 350).unwrap().cp, 0x20);
    assert!(l.key_at(5, 5).is_none());
    let pts = [
        Point {
            x: -3,
            y: 466,
            t_ms: 700,
        },
        Point {
            x: 9,
            y: 10,
            t_ms: 1,
        },
    ];
    assert_eq!(unpack_points(&pack_points(&pts)).unwrap(), pts);
    assert!(unpack_points(&[0; 7]).is_err());
}

#[test]
fn custom_layout_works() {
    // two rows of five letters, nothing like QWERTY
    let keys = "abcdefghij"
        .chars()
        .enumerate()
        .map(|(i, c)| agentlink_keys::Key {
            cp: c as u32,
            x: 50 * (i % 5) as i16,
            y: 60 * (i / 5) as i16,
            w: 50,
            h: 60,
        })
        .collect();
    let lex = Lexicon::from_ranked(["bad", "fig", "jade", "hi", "ace"]);
    let dec = Decoder::new(Layout::new(keys), lex);
    let mut rng = Rng::new(2);
    let s = synth_stroke(dec.layout(), "jade", &mut rng, &SynthParams::default()).unwrap();
    assert_eq!(dec.decode_stroke(&s, 3)[0].word, "jade");
}

/// Taps on the keys of `word`, each offset by `off` (in half-widths, half-heights of its key).
fn taps_off(dec: &Decoder, word: &str, off: &[(f32, f32)]) -> Vec<Point> {
    word.chars()
        .zip(off.iter().cycle())
        .map(|(ch, (dx, dy))| {
            let Some(k) = dec.layout().keys().iter().find(|k| k.cp == ch as u32) else {
                panic!("no key for {ch}");
            };
            let c = k.centre();
            Point {
                x: (c[0] + dx * f32::from(k.w) / 2.0) as i16,
                y: (c[1] + dy * f32::from(k.h) / 2.0) as i16,
                t_ms: 0,
            }
        })
        .collect()
}

fn words(c: &[agentlink_keys::Candidate]) -> Vec<&str> {
    c.iter().map(|c| c.word.as_str()).collect()
}

/// Hardware finding (issue 20261206-4c7d): `dram` and `py` tapped at their key centres became
/// `seam` and `oh`.
#[test]
fn centred_taps_spell_words_missing_from_the_lexicon() {
    let dec = decoder();
    // within tap_centre (0.35) of the half-size, in every direction
    let near = [(0.0, 0.0), (0.3, -0.3), (-0.3, 0.3), (0.3, 0.3)];
    for w in ["dram", "py", "thr", "kbd", "esp", "idf"] {
        for lit in [Literal::Auto, Literal::First] {
            let c = dec.decode_taps_with(&taps_off(&dec, w, &near), 4, lit);
            assert_eq!(c[0].word, w, "{lit:?} {:?}", words(&c));
        }
    }
}

#[test]
fn off_centre_taps_on_their_keys_spell_as_tapped_with_the_word_next() {
    let dec = decoder();
    // on the key, but off its centre
    let edge = [(0.6, 0.0), (-0.5, 0.5), (0.0, -0.6)];
    for (tapped, want) in [
        ("teh", "the"),
        ("thw", "the"),
        ("hrllo", "hello"),
        ("woeld", "world"),
    ] {
        for lit in [Literal::Auto, Literal::First] {
            let c = dec.decode_taps_with(&taps_off(&dec, tapped, &edge), 4, lit);
            assert_eq!(c[0].word, tapped, "{lit:?} {:?}", words(&c));
            assert_eq!(c[1].word, want, "{lit:?} {:?}", words(&c));
        }
    }
    // one or two taps are spelled as tapped however sloppy
    for w in ["py", "rs", "q"] {
        let c = dec.decode_taps(&taps_off(&dec, w, &edge), 4);
        assert_eq!(c[0].word, w, "{:?}", words(&c));
    }
}

/// The one exception: a much likelier word one key away, the tap on the edge next to its key.
#[test]
fn a_tap_on_the_edge_next_to_a_much_likelier_word_corrects() {
    let dec = decoder();
    // "the" with the e tap 2 px over the edge onto w: on w, 2 px from e
    let mut taps = taps_off(&dec, "the", &[(0.0, 0.0)]);
    let (w, e) = (key(&dec, 'w'), key(&dec, 'e'));
    taps[2].x = e.x - 2;
    assert_eq!(
        dec.layout().key_at(taps[2].x, taps[2].y).map(|k| k.cp),
        Some(w.cp)
    );
    let c = dec.decode_taps(&taps, 4);
    assert_eq!(words(&c)[..2], ["the", "thw"], "{:?}", words(&c));
    // glued to a symbol: as tapped
    let c = dec.decode_taps_with(&taps, 4, Literal::First);
    assert_eq!(c[0].word, "thw", "{:?}", words(&c));
    // 8 px in from the edge (the hardware test's 14 px off centre): as tapped
    taps[2].x = e.x - 8;
    let c = dec.decode_taps(&taps, 4);
    assert_eq!(words(&c)[..2], ["thw", "the"], "{:?}", words(&c));
    // two letters swapped, each tap on its key: as tapped
    let c = dec.decode_taps(&taps_off(&dec, "teh", &[(0.0, 0.0)]), 4);
    assert_eq!(c[0].word, "teh", "{:?}", words(&c));
}

/// A tap off every key, or nearer another key's centre than its own, leaves it to the decoder.
#[test]
fn taps_off_their_keys_correct_to_a_word() {
    let dec = Decoder::new(
        agentlink_keys::synth::gapped_qwerty(480, (44, 62), (3, 8)),
        Lexicon::english(),
    );
    // "hello" with the e tap in the gap under the row, nearer d's centre than e's
    let mut taps = taps_off(&dec, "hello", &[(0.0, 0.0)]);
    let (e, d) = (key(&dec, 'e'), key(&dec, 'd'));
    taps[1] = Point {
        x: d.x + d.w / 2 - 6,
        y: e.y + e.h + 4,
        t_ms: 0,
    };
    assert!(dec.layout().key_at(taps[1].x, taps[1].y).is_none());
    let c = dec.decode_taps(&taps, 4);
    assert_eq!(words(&c)[..2], ["hello", "hdllo"], "{:?}", words(&c));
}

fn key(dec: &Decoder, ch: char) -> agentlink_keys::Key {
    let Some(k) = dec.layout().keys().iter().find(|k| k.cp == ch as u32) else {
        panic!("no key for {ch}");
    };
    *k
}

#[test]
fn the_literal_spelling_is_always_a_candidate() {
    let dec = decoder();
    let lex = Lexicon::english();
    let sp = SynthParams {
        tap_sigma: 0.45,
        ..SynthParams::default()
    };
    let mut rng = Rng::new(7);
    let mut list: Vec<String> = lex.top_words(400).iter().map(ToString::to_string).collect();
    list.extend(["dram", "py", "kbd", "xyzzy", "qq"].map(String::from));
    for w in &list {
        let Some(taps) = synth_taps(dec.layout(), w, &mut rng, &sp) else {
            panic!("{w} is off the layout");
        };
        let literal: Option<String> = taps
            .iter()
            .map(|p| {
                let k = dec.layout().key_at(p.x, p.y)?;
                char::from_u32(k.cp).filter(|c| c.is_alphabetic())
            })
            .collect();
        // a tap off every letter key spells its nearest one: not checked here
        let Some(literal) = literal else { continue };
        for (n, lit) in [(2, Literal::Auto), (4, Literal::Auto), (4, Literal::First)] {
            let c = dec.decode_taps_with(&taps, n, lit);
            let at = c.iter().position(|c| c.word == literal);
            assert!(
                at.is_some_and(|i| i <= 1),
                "{w} as {literal}: {:?}",
                words(&c)
            );
            if lit == Literal::First {
                assert_eq!(at, Some(0));
            }
        }
    }
}

/// Hardware finding (issue 20261207-ef75): on the e-reader's 44x62 keys, taps up to 14 px across
/// and 16 px down from the centre, always on the right key, typed `bluest` for `kbtest` and `pay`
/// or `oar` for `ota`. Taps that land on their keys spell what was tapped; the dictionary's words
/// follow as candidates.
#[test]
fn taps_inside_their_keys_spell_what_was_tapped() {
    let reader = Decoder::new(
        agentlink_keys::synth::gapped_qwerty(480, (44, 62), (3, 8)),
        Lexicon::english(),
    );
    for dec in [&reader, &decoder()] {
        for w in ["kbtest", "ota", "agentlink", "json", "the", "dram", "idf"] {
            for seed in 0..40 {
                let mut rng = Rng::new(seed);
                let taps = synth_taps_within(dec.layout(), w, &mut rng, 14.0, 16.0).unwrap();
                for (t, ch) in taps.iter().zip(w.chars()) {
                    assert_eq!(dec.layout().key_at(t.x, t.y).map(|k| k.cp), Some(ch as u32));
                }
                let c = dec.decode_taps(&taps, 4);
                assert_eq!(c[0].word, w, "seed {seed}: {:?}", words(&c));
                if w.len() > 2 {
                    assert!(c.len() > 1, "dictionary words follow: {:?}", words(&c));
                }
            }
        }
    }
}
