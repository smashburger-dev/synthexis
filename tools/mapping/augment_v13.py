# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Build leak-checked ds-v13c from ds-v11c with balanced general augmentation.

  python3 tools/mapping/augment_v13.py

Keeps all 9 dev splits untouched for apples-to-apples comparison against v11/v12.
Includes v12's 5 general categories at 1x (instead of 2x) plus 4 new general EN/DE categories:
  1. Oscillator / module letter disambiguation (Osc A/B/C, Filter 1/2) & 3-4 target alternating fan-outs
  2. Paired-axis XY pad mappings (G:hand.pinch + S:hand.y / S:hand.x -> 2 paired routes)
  3. Drum / hi-hat / snare roll patterns with subdivision & optional note (no pitch hallucination)
  4. Step/cycle mode (mode:step) & Synthexis MIDI arp.octaves / arp.rate jumps

Every augmented row passes strict anti-leakage checks against data/mapping/eval/expanded.jsonl
(word SequenceMatcher ratio < 0.60 and zero shared word 6-grams) and frame vocab checks.
"""

import json
import random
import shutil
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import augment_v12 as v12  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "data" / "mapping"
SRC = DATA / "train" / "ds-v11c"
DST = DATA / "train" / "ds-v13c"

MODULES_EN = ["oscillator A", "oscillator B", "oscillator C", "osc A", "osc B", "osc C", "filter 1", "filter 2", "sub osc", "noise osc", "A", "B", "C"]
MODULES_DE = ["Oszillator A", "Oszillator B", "Oszillator C", "Osc A", "Osc B", "Osc C", "Filter 1", "Filter 2", "Sub-Osc", "A", "B", "C"]
MOD_PARAMS = [
    ("unison.detune", ["detune", "unison detune"], ["Detune", "Unison-Detune"]),
    ("osc.shape", ["wavetable position", "shape", "warp"], ["Wavetable-Position", "Wellenform", "Warp"]),
    ("osc.level", ["level", "osc level", "volume"], ["Level", "Pegel", "Lautstärke"]),
    ("amp.gain", ["gain", "level", "volume"], ["Gain", "Pegel", "Lautstärke"]),
    ("amp.pan", ["pan", "panning"], ["Pan", "Panorama"]),
    ("filter.cutoff", ["cutoff", "filter cutoff"], ["Cutoff", "Filter-Cutoff"]),
    ("filter.resonance", ["resonance", "res"], ["Resonanz", "Res"]),
    ("fx.drive", ["drive", "saturation"], ["Drive", "Sättigung"]),
    ("fx.reverb.mix", ["reverb mix", "reverb"], ["Reverb-Mix", "Reverb"]),
    ("fx.delay.feedback", ["delay feedback", "feedback"], ["Delay-Feedback", "Feedback"]),
]
NOTES = ["C3", "D3", "E3", "F3", "G3", "A3", "C4", "D4", "E4", "F#4", "G4", "A4", "C#5", "D5", "E5"]
SUBDIVS_EN = ["eighths", "16ths", "quarters", "triplets", "eighth notes", "sixteenth notes"]
SUBDIVS_DE = ["Achtel", "Sechzehntel", "Viertel", "Triolen", "Achteln", "Sechzehnteln"]
ROLL_PATS = [
    ("hi-hat pattern", ["hi-hat roll", "hat roll", "hi-hat pattern"], ["Hi-Hat-Roll", "Hi-Hat-Pattern"]),
    ("snare roll", ["snare roll", "snare fill"], ["Snare-Roll", "Snare-Fill"]),
    ("trap roll", ["trap roll", "trap hi-hat"], ["Trap-Roll"]),
    ("kick pattern", ["kick roll", "kick pattern"], ["Kick-Pattern"]),
    ("clap pattern", ["clap roll", "clap pattern"], ["Clap-Pattern"]),
    ("percussion loop", ["percussion roll", "perc loop"], ["Percussion-Loop"]),
]
STEP_PARAMS = [
    ("osc.shape", ["warp mode", "wavetable mode", "osc shape", "wave mode"], ["Warp-Modus", "Wellenform-Modus", "Osc-Shape"]),
    ("filter.cutoff", ["filter mode", "filter type"], ["Filter-Modus", "Filter-Typ"]),
    ("fx.delay.time", ["delay division", "echo mode"], ["Delay-Modus", "Echo-Teilung"]),
    ("fx.reverb.decay", ["reverb mode", "hall preset"], ["Reverb-Modus", "Hall-Modus"]),
    ("fx.drive", ["distortion mode", "sat mode"], ["Distortion-Modus", "Sättigungs-Modus"]),
]


def make_osc_fanout_rows(rng: random.Random, n: int) -> list[dict]:
    """3- and 4-target fan-outs naming Oscillator A/B/C/1/2 (never CHORD!)."""
    rows = []
    sources = [
        ("hand.y", "raise my {s}hand", "meine {sd}Hand hebe"),
        ("hand.x", "slide my {s}hand sideways", "meine {sd}Hand zur Seite schiebe"),
        ("hand.roll", "tilt my {s}hand right", "meine {sd}Hand nach rechts kippe"),
        ("hand.spread", "spread my {s}fingers", "meine {sd}Finger spreize"),
        ("hand.openness", "open my {s}hand", "meine {sd}Hand öffne"),
    ]
    for k in range(n):
        lang = "en" if rng.random() < 0.55 else "de"
        side = rng.choice(["left", "right", None])
        src, s_en_t, s_de_t = rng.choice(sources)
        s_en = f"{side} " if side else ""
        s_de = f"{v12.SIDE_DE_F[side]} " if side else ""
        n_tgt = rng.choice([2, 3, 4])
        chosen = rng.sample(MOD_PARAMS, n_tgt)
        mods = rng.sample(MODULES_EN if lang == "en" else MODULES_DE, n_tgt)
        clauses = []
        routes = []
        for idx, ((pid, en_l, de_l), mod) in enumerate(zip(chosen, mods)):
            pname = rng.choice(en_l if lang == "en" else de_l)
            # Alternate rise / drop across targets so model learns per-route INV.
            falls = (idx % 2 == 1) if n_tgt >= 2 else (rng.random() < 0.4)
            use_mod = idx < n_tgt - 1 or rng.random() < 0.65
            if lang == "en":
                verb = rng.choice(["rises", "goes up", "increases"] if not falls else ["drops", "goes down", "decreases"])
                if use_mod:
                    clauses.append(f"the {pname} of {mod} {verb}" if rng.random() < 0.65 else f"{mod} {pname} {verb}")
                else:
                    clauses.append(f"the {pname} {verb}")
            else:
                verb = rng.choice(["steigt", "hochgeht", "größer wird"] if not falls else ["sinkt", "runtergeht", "kleiner wird"])
                if use_mod:
                    clauses.append(f"{pname} von {mod} {verb}" if rng.random() < 0.65 else f"{mod} {pname} {verb}")
                else:
                    clauses.append(f"{pname} {verb}")
            r = ["<route>", f"S:{src}"]
            if side:
                r.append(f"side:{side}")
            r.append(f"T:param:{pid}")
            if falls:
                r.append("INV")
            r.append("</route>")
            routes.append((r, mod if use_mod else None))

        if len(clauses) == 2:
            body = f"{clauses[0]} and {clauses[1]}" if lang == "en" else f"{clauses[0]} und {clauses[1]}"
        else:
            conj = "and" if lang == "en" else "und"
            body = ", ".join(clauses[:-1]) + f" {conj} {clauses[-1]}"
        if lang == "en":
            text = f"When I {s_en_t.format(s=s_en)}, {body}."
        else:
            text = f"Wenn ich {s_de_t.format(sd=s_de)}, soll {body}."

        # Attach PLUGIN/PNAME spans safely only when uniquely located (keeps zero OOV, valid pointers).
        frame = ["I:map"]
        search_from = 0
        for r, mod in routes:
            if mod and len(mod) > 1:
                idx_pos = text.lower().find(mod.lower(), search_from)
                if idx_pos >= 0:
                    sp = [idx_pos, idx_pos + len(mod)]
                    search_from = sp[1]
                    insert_at = len(r) - 2 if r[-2] == "INV" else len(r) - 1
                    r = r[:insert_at] + ["PLUGIN", sp] + r[insert_at:]
            frame.extend(r)
        rows.append({"id": f"v13_osc_{k}", "edit_id": f"v13_osc_{k}", "text": text, "register": "v13_oscfan", "lang": lang, "frame": frame, "bio": None})
    return rows


def make_xy_pair_rows(rng: random.Random, n: int) -> list[dict]:
    """Paired-axis XY mappings (Y -> target 1, X -> target 2) with and without pinch hold."""
    pairs = [
        ("param:macro", "macro 1", "macro 2", "Macro 1", "Macro 2"),
        ("param:macro", "macro 3", "macro 4", "Macro 3", "Macro 4"),
        ("param:filter.cutoff", "cutoff", "resonance", "Cutoff", "Resonanz"),
        ("param:fx.reverb.mix", "reverb", "delay", "Reverb", "Delay"),
        ("param:fx.delay.time", "delay time", "feedback", "Delay-Zeit", "Feedback"),
        ("param:amp.gain", "volume", "pan", "Lautstärke", "Pan"),
        ("param:fx.drive", "drive", "tone", "Drive", "Tone"),
        ("param:osc.shape", "warp", "detune", "Warp", "Detune"),
    ]
    rows = []
    for k in range(n):
        lang = "en" if rng.random() < 0.55 else "de"
        side = rng.choice(["left", "right", None])
        pinch = rng.random() < 0.65
        t1_tok, n1_en, n2_en, n1_de, n2_de = rng.choice(pairs)
        t2_tok = t1_tok if t1_tok == "param:macro" else rng.choice([
            "param:filter.resonance", "param:fx.delay.mix", "param:fx.delay.feedback",
            "param:amp.pan", "param:fx.tone", "param:unison.detune",
        ])
        if t1_tok == "param:filter.cutoff":
            t2_tok = "param:filter.resonance"
        elif t1_tok == "param:fx.reverb.mix":
            t2_tok = "param:fx.delay.mix"
        elif t1_tok == "param:fx.delay.time":
            t2_tok = "param:fx.delay.feedback"
        elif t1_tok == "param:amp.gain":
            t2_tok = "param:amp.pan"
        elif t1_tok == "param:fx.drive":
            t2_tok = "param:fx.tone"
        elif t1_tok == "param:osc.shape":
            t2_tok = "param:unison.detune"

        y_first = rng.random() < 0.65
        s1, s2 = ("hand.y", "hand.x") if y_first else ("hand.x", "hand.y")
        n1, n2 = (n1_en, n2_en) if lang == "en" else (n1_de, n2_de)
        if lang == "en":
            ax = "up and down and left and right" if y_first else "left and right and up and down"
            s_en = f"my {side} hand" if side else "my hand"
            if pinch:
                text = rng.choice([
                    f"By pinching with {s_en} and moving {ax}, map to {n1} and {n2}.",
                    f"Pinch {s_en} and drag {ax} to steer {n1} and {n2}.",
                    f"While I pinch and move {ax}, control {n1} and {n2}.",
                ])
            else:
                text = f"Move {s_en} {ax} to control {n1} and {n2}."
        else:
            ax = "hoch und runter sowie links und rechts" if y_first else "links und rechts sowie hoch und runter"
            s_de = f"meine {v12.SIDE_DE_F[side]} Hand" if side else "meine Hand"
            if pinch:
                text = rng.choice([
                    f"Wenn ich mit der {'linken ' if side=='left' else 'rechten ' if side=='right' else ''}Hand pinche und {ax} bewege, steuere {n1} und {n2}.",
                    f"Durch Pinchen und Bewegen ({ax}) will ich {n1} und {n2} regeln.",
                ])
            else:
                text = f"Bewege {s_de} {ax}, um {n1} und {n2} zu steuern."

        frame = ["I:map"]
        for s_tok, t_tok, nm in ((s1, t1_tok, n1), (s2, t2_tok, n2)):
            frame.append("<route>")
            if pinch:
                frame.append("G:hand.pinch")
                if side:
                    frame.append(f"side:{side}")
            frame.append(f"S:{s_tok}")
            if side:
                frame.append(f"side:{side}")
            frame.append(f"T:{t_tok}")
            if t_tok == "param:macro":
                sp = v12.span(text, nm)
                if sp:
                    frame.extend(["PNAME", sp])
            frame.append("</route>")
        rows.append({"id": f"v13_xy_{k}", "edit_id": f"v13_xy_{k}", "text": text, "register": "v13_xypair", "lang": lang, "frame": frame, "bio": None})
    return rows


def make_drum_roll_rows(rng: random.Random, n: int) -> list[dict]:
    """Hi-hat / snare / trap rolls with rhythmic subdivision & note (no T:param:pitch!)."""
    rows = []
    for k in range(n):
        lang = "en" if rng.random() < 0.55 else "de"
        side = rng.choice(["left", "right", None])
        two = rng.random() < 0.45
        if not two:
            f = rng.choice(v12.FINGERS)
            pat_id, en_l, de_l = rng.choice(ROLL_PATS)
            pname = rng.choice(en_l if lang == "en" else de_l)
            sub = rng.choice(SUBDIVS_EN if lang == "en" else SUBDIVS_DE)
            note = rng.choice(NOTES) if rng.random() < 0.75 else None
            if lang == "en":
                s_en = f" on my {side} hand" if side else ""
                n_en = f" on {note}" if note else ""
                text = f"My {f} finger{s_en} triggers a {pname} in {sub}{n_en}."
            else:
                s_de = f" an der {v12.SIDE_DE_DAT[side]} Hand" if side else ""
                n_de = f" auf {note}" if note else ""
                text = f"Mein {v12.FINGER_DE[f]}{s_de} spielt einen {pname} in {sub}{n_de}."
            frame = ["I:map", "<route>", f"S:hand.finger.{f}"]
            if side:
                frame.append(f"side:{side}")
            frame.append(f"T:midi.pattern:{pat_id}")
            if note:
                sp = v12.span(text, note)
                if sp:
                    frame.extend(["NOTE", sp])
            frame.append("</route>")
        else:
            f1, f2 = rng.sample(v12.FINGERS, 2)
            p1, en1, de1 = rng.choice(ROLL_PATS)
            p2, en2, de2 = rng.choice(ROLL_PATS)
            nm1 = rng.choice(en1 if lang == "en" else de1)
            nm2 = rng.choice(en2 if lang == "en" else de2)
            sb1, sb2 = rng.sample(SUBDIVS_EN if lang == "en" else SUBDIVS_DE, 2)
            nt1, nt2 = rng.sample(NOTES, 2)
            if lang == "en":
                s_en = f" on my {side} hand" if side else ""
                text = f"My {f1}{s_en} plays a {nm1} in {sb1} on {nt1} and my {f2} plays a {nm2} in {sb2} on {nt2}."
            else:
                s_de = f" an der {v12.SIDE_DE_DAT[side]} Hand" if side else ""
                text = f"Mein {v12.FINGER_DE[f1]}{s_de} spielt {nm1} in {sb1} auf {nt1} und mein {v12.FINGER_DE[f2]} {nm2} in {sb2} auf {nt2}."
            frame = ["I:map"]
            for fx, px, nx in ((f1, p1, nt1), (f2, p2, nt2)):
                frame.extend(["<route>", f"S:hand.finger.{fx}"])
                if side:
                    frame.append(f"side:{side}")
                frame.append(f"T:midi.pattern:{px}")
                sp = v12.span(text, nx)
                if sp:
                    frame.extend(["NOTE", sp])
                frame.append("</route>")
        rows.append({"id": f"v13_roll_{k}", "edit_id": f"v13_roll_{k}", "text": text, "register": "v13_drumroll", "lang": lang, "frame": frame, "bio": None})
    return rows


def make_step_and_arp_rows(rng: random.Random, n: int) -> list[dict]:
    """mode:step parameter switching + Synthexis MIDI arp.octaves / arp.rate jumps."""
    rows = []
    for k in range(n):
        lang = "en" if rng.random() < 0.55 else "de"
        f = rng.choice(v12.FINGERS)
        side = rng.choice(["left", "right", None])
        kind = k % 3
        if kind == 0:
            pid, en_l, de_l = rng.choice(STEP_PARAMS)
            nm = rng.choice(en_l if lang == "en" else de_l)
            if lang == "en":
                s_en = f" on my {side} hand" if side else ""
                text = f"The {nm} should step to the next setting when I show my {f}{s_en}."
            else:
                s_de = f" an der {v12.SIDE_DE_DAT[side]} Hand" if side else ""
                text = f"Der {nm} soll weiterschalten, wenn ich meinen {v12.FINGER_DE_ACC[f]}{s_de} zeige."
            frame = ["I:map", "<route>", f"S:hand.finger.{f}"]
            if side:
                frame.append(f"side:{side}")
            frame.extend([f"T:param:{pid}", "mode:step", "</route>"])
        elif kind == 1:
            v1, v2 = rng.choice([("1", "2"), ("2", "3"), ("1", "3"), ("2", "4")])
            if lang == "en":
                s_en = f" on my {side} hand" if side else ""
                text = f"Showing my {f}{s_en} switches the arpeggiator octaves from {v1} to {v2}."
            else:
                s_de = f" an der {v12.SIDE_DE_DAT[side]} Hand" if side else ""
                text = f"Wenn ich den {v12.FINGER_DE_ACC[f]}{s_de} zeige, wechseln die Oktaven im Arpeggiator von {v1} auf {v2}."
            sp1, sp2 = v12.span(text, v1), v12.span(text, v2)
            if not sp1 or not sp2:
                continue
            frame = ["I:map", "<route>", f"S:hand.finger.{f}"]
            if side:
                frame.append(f"side:{side}")
            frame.extend(["T:midi.prop:arp.octaves", "VALUE", sp1, "VALUE", sp2, "</route>"])
        else:
            v1, v2 = rng.choice([("1/4", "1/8"), ("1/8", "1/16"), ("1/16", "1/32"), ("quarters", "eighths")])
            if lang == "en":
                s_en = f" on my {side} hand" if side else ""
                text = f"Raising my {f}{s_en} toggles the arp speed between {v1} and {v2}."
            else:
                s_de = f" an der {v12.SIDE_DE_DAT[side]} Hand" if side else ""
                text = f"Mit dem {v12.FINGER_DE[f]}{s_de} springt das Arp-Tempo zwischen {v1} und {v2}."
            sp1, sp2 = v12.span(text, v1), v12.span(text, v2)
            if not sp1 or not sp2:
                continue
            frame = ["I:map", "<route>", f"S:hand.finger.{f}"]
            if side:
                frame.append(f"side:{side}")
            frame.extend(["T:midi.prop:arp.rate", "VALUE", sp1, "VALUE", sp2, "</route>"])
        rows.append({"id": f"v13_step_{k}", "edit_id": f"v13_step_{k}", "text": text, "register": "v13_steparp", "lang": lang, "frame": frame, "bio": None})
    return rows


def main() -> None:
    rng = random.Random(20261227)
    if DST.exists():
        shutil.rmtree(DST)
    DST.mkdir(parents=True)
    for f in SRC.iterdir():
        if f.name == "train_cat.jsonl":
            continue
        shutil.copy2(f, DST / f.name)

    vocab = set()
    for f in SRC.glob("*.jsonl"):
        for line in open(f):
            vocab.update(t for t in json.loads(line)["frame"] if isinstance(t, str))

    ev_words, ev_grams = v12.load_eval_filter()
    v12_cands = (
        v12.make_fist_rows(rng, 2000)
        + v12.make_all_finger_rows(rng, 1400)
        + v12.make_side_carry_rows(rng, 2000)
        + v12.make_fanout_and_midi_rows(rng, 1800)
        + v12.make_roll_and_freeze_rows(rng, 1200)
    )
    v13_cands = (
        make_osc_fanout_rows(rng, 2400)
        + make_xy_pair_rows(rng, 1800)
        + make_drum_roll_rows(rng, 1800)
        + make_step_and_arp_rows(rng, 1400)
    )
    kept_v12, kept_v13, leaked, oov = [], [], 0, 0
    for target, batch in ((kept_v12, v12_cands), (kept_v13, v13_cands)):
        for r in batch:
            if any(isinstance(t, str) and t not in vocab for t in r["frame"]):
                oov += 1
                continue
            if v12.is_leaked(r["text"], ev_words, ev_grams, ratio_cap=0.60):
                leaked += 1
                continue
            target.append(r)

    base_rows = [json.loads(l) for l in open(SRC / "train_cat.jsonl")]
    # Keep both v12 and v13 augmentation at 1x (better generalization, less calibration bias).
    merged = base_rows + kept_v12 + kept_v13
    rng.shuffle(merged)
    with open(DST / "train_cat.jsonl", "w") as w:
        for r in merged:
            w.write(json.dumps(r, ensure_ascii=False) + "\n")

    from collections import Counter
    reg_counts = Counter(r["register"] for r in kept_v12 + kept_v13)
    stats = {
        "base_train_cat": len(base_rows),
        "v12_kept_1x": len(kept_v12),
        "v13_kept_1x": len(kept_v13),
        "oov_dropped": oov,
        "leaked_dropped": leaked,
        "total_train_cat": len(merged),
        "by_register": dict(sorted(reg_counts.items())),
    }
    (DST / "augment_v13.json").write_text(json.dumps(stats, indent=2))
    print(json.dumps(stats, indent=2))


if __name__ == "__main__":
    main()
