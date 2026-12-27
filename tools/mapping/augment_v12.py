# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Build leak-checked ds-v12c from ds-v11c with targeted synthetic augmentation.

  python3 tools/mapping/augment_v12.py

Keeps all 9 dev splits untouched for apples-to-apples comparison against v11.
Generates balanced EN + DE examples covering the documented v11 failure modes:
  1. Contrastive "open/close fist" / "Faust oeffnen/schliessen" (INV matrix)
  2. Behavior-described all-finger chord/note/pattern sets & presets
  3. Anaphoric multi-route side carry-over ("my hand", "meine Hand")
  4. 3-target fan-out, elliptical arp.style, clean midi.pattern, lone macros
  5. German/English roll left/right direction + reverb/delay freeze toggles

Every new row passes strict anti-leakage checks against data/mapping/eval/expanded.jsonl
(word SequenceMatcher ratio < 0.60 and zero shared word 6-grams) and frame vocab checks.
"""

import difflib
import json
import random
import re
import shutil
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "data" / "mapping"
SRC = DATA / "train" / "ds-v11c"
DST = DATA / "train" / "ds-v12c"
EVAL = DATA / "eval" / "expanded.jsonl"

FINGERS = ["thumb", "index", "middle", "ring", "pinky"]
FINGER_DE = {
    "thumb": "Daumen",
    "index": "Zeigefinger",
    "middle": "Mittelfinger",
    "ring": "Ringfinger",
    "pinky": "kleiner Finger",
}
FINGER_DE_ACC = {
    "thumb": "Daumen",
    "index": "Zeigefinger",
    "middle": "Mittelfinger",
    "ring": "Ringfinger",
    "pinky": "kleinen Finger",
}
SIDE_EN = {"left": "left", "right": "right"}
SIDE_DE_F = {"left": "linke", "right": "rechte"}
SIDE_DE_DAT = {"left": "linken", "right": "rechten"}

PARAMS = [
    ("filter.cutoff", ["cutoff", "filter cutoff", "low pass cutoff"], ["Cutoff", "Filter Cutoff", "Filterfrequenz"]),
    ("filter.resonance", ["resonance", "filter resonance", "res"], ["Resonanz", "Filter-Resonanz"]),
    ("fx.delay.feedback", ["delay feedback", "echo feedback", "feedback"], ["Delay-Feedback", "Echo-Feedback", "Feedback"]),
    ("fx.delay.mix", ["delay mix", "echo mix", "delay amount"], ["Delay-Mix", "Echo-Mix", "Delay-Anteil"]),
    ("fx.delay.time", ["delay time", "echo time"], ["Delay-Zeit", "Echo-Zeit"]),
    ("fx.reverb.mix", ["reverb mix", "reverb amount", "wet mix"], ["Reverb-Mix", "Hall-Anteil", "Reverb"]),
    ("fx.reverb.decay", ["reverb decay", "reverb size", "reverb tail"], ["Reverb-Decay", "Hallfahne", "Halldauer"]),
    ("fx.drive", ["drive", "saturation", "distortion drive"], ["Drive", "Sättigung", "Verzerrung"]),
    ("fx.eq.freq", ["eq frequency", "low cut", "high cut", "filter freq"], ["EQ-Frequenz", "Low Cut", "High Cut"]),
    ("fx.eq.gain", ["eq gain", "band gain", "boost"], ["EQ-Gain", "Lautstärke-Band"]),
    ("fx.eq.q", ["q", "q factor", "bandwidth"], ["Q", "Q-Faktor", "Bandbreite"]),
    ("stereo.width", ["stereo width", "width"], ["Stereobreite", "Breite"]),
    ("amp.gain", ["volume", "gain", "level"], ["Lautstärke", "Gain", "Pegel"]),
    ("amp.pan", ["pan", "panning"], ["Pan", "Panorama"]),
    ("env.attack", ["attack"], ["Attack"]),
    ("env.release", ["release"], ["Release"]),
    ("osc.shape", ["warp", "wavetable position", "shape"], ["Warp", "Wellenform"]),
    ("lfo.rate", ["lfo rate", "rate", "speed"], ["LFO-Rate", "Geschwindigkeit"]),
]

TRACKS_EN = ["the pad", "the lead", "the bass", "the keys", "the pluck", "the synth", "the vocals", "the arp"]
TRACKS_DE = ["dem Pad", "dem Lead", "dem Bass", "den Keys", "dem Synth", "den Vocals", "dem Arp"]
ARP_STYLES = ["up", "down", "updown", "diverge", "converge", "random", "pinky up", "thumb up", "chord", "inside out"]
PATTERNS = [
    ("hi-hat pattern", ["hi-hat pattern", "hat groove", "hi-hat rhythm"], ["Hi-Hat-Pattern", "Hi-Hat-Rhythmus"]),
    ("kick pattern", ["kick pattern", "kick loop"], ["Kick-Pattern", "Kick-Loop"]),
    ("clap pattern", ["clap pattern", "clap groove"], ["Clap-Pattern"]),
    ("snare roll", ["snare roll", "snare fill"], ["Snare-Roll", "Snare-Fill"]),
    ("trap roll", ["trap roll"], ["Trap-Roll"]),
    ("percussion loop", ["percussion loop", "perc loop"], ["Percussion-Loop"]),
    ("fill", ["drum fill", "fill"], ["Fill", "Drum-Fill"]),
    ("arp", ["arp pattern", "arpeggio"], ["Arp-Pattern", "Arpeggio"]),
    ("pattern 1", ["pattern 1", "pattern one"], ["Pattern 1"]),
    ("pattern 2", ["pattern 2", "pattern two"], ["Pattern 2"]),
    ("pattern 3", ["pattern 3", "pattern three"], ["Pattern 3"]),
]
MACROS = [1, 2, 3, 4, 5, 6, 7, 8]
TOGGLE_EFFECTS = [
    ("reverb", ["reverb freeze", "hall freeze", "freeze", "reverb"], ["Reverb-Freeze", "Hall-Freeze", "Freeze", "Reverb"]),
    ("delay", ["delay freeze", "echo freeze", "delay"], ["Delay-Freeze", "Echo-Freeze", "Delay"]),
    ("filter", ["filter"], ["Filter"]),
    ("distortion", ["distortion", "drive"], ["Distortion", "Verzerrung"]),
    ("chorus", ["chorus"], ["Chorus"]),
    ("phaser", ["phaser"], ["Phaser"]),
    ("flanger", ["flanger"], ["Flanger"]),
    ("compressor", ["compressor"], ["Kompressor"]),
]
RISES_EN = ["goes up", "rises", "increases", "gets higher", "opens up", "turns up", "gets louder"]
FALLS_EN = ["goes down", "falls", "drops", "decreases", "gets lower", "turns down", "gets quieter"]
RISES_DE = ["hochgeht", "steigt", "größer wird", "lauter wird", "aufdreht", "höher wird"]
FALLS_DE = ["runtergeht", "sinkt", "kleiner wird", "leiser wird", "runterdreht", "tiefer wird"]
NEUTRAL_EN = ["control", "drive", "modulate", "steer", "automate", "shape"]
NEUTRAL_DE = ["steuern", "regeln", "modulieren", "kontrollieren"]


def words(t: str) -> list[str]:
    return re.findall(r"\w+", t.casefold())


def grams(w: list[str], n: int = 6) -> set[str]:
    return {" ".join(w[i:i + n]) for i in range(len(w) - n + 1)}


def load_eval_filter():
    ev_words = [words(json.loads(l)["text"]) for l in open(EVAL)]
    ev_grams = set().union(*(grams(w) for w in ev_words))
    return ev_words, ev_grams


def is_leaked(text: str, ev_words, ev_grams, ratio_cap: float = 0.60) -> bool:
    w = words(text)
    if grams(w) & ev_grams:
        return True
    sm = difflib.SequenceMatcher(None, b=w)
    for e in ev_words:
        sm.set_seq1(e)
        if sm.real_quick_ratio() >= ratio_cap and sm.quick_ratio() >= ratio_cap:
            if sm.ratio() >= ratio_cap:
                return True
    return False


def span(text: str, sub: str) -> list[int] | None:
    i = text.lower().find(sub.lower())
    if i < 0:
        return None
    return [i, i + len(sub)]


def pick_param(rng: random.Random, lang: str, exclude: set[str] | None = None):
    cands = [p for p in PARAMS if not exclude or p[0] not in exclude]
    pid, en, de = rng.choice(cands)
    return pid, rng.choice(en if lang == "en" else de)


def make_fist_rows(rng: random.Random, n: int) -> list[dict]:
    rows = []
    for k in range(n):
        lang = "en" if rng.random() < 0.55 else "de"
        side = rng.choice(["left", "right", None])
        pid, pname = pick_param(rng, lang)
        case = k % 5
        side_en = f"{side} " if side else ""
        side_de_acc = f"{SIDE_DE_F[side]} " if side else ""
        side_de_dat = f"{SIDE_DE_DAT[side]} " if side else ""
        inv = False
        if lang == "en":
            if case == 0:
                text = f"When I open my {side_en}fist, the {pname} {rng.choice(RISES_EN)}."
            elif case == 1:
                text = f"When I open my {side_en}fist, the {pname} {rng.choice(FALLS_EN)}."
                inv = True
            elif case == 2:
                text = f"Let me {rng.choice(NEUTRAL_EN)} the {pname} by opening and closing my {side_en}fist."
            elif case == 3:
                text = f"Closing my {side_en}fist makes the {pname} {rng.choice(RISES_EN)}."
                inv = True
            else:
                text = f"As I clench my {side_en}fist shut, the {pname} {rng.choice(FALLS_EN)}."
        else:
            if case == 0:
                text = f"Wenn ich meine {side_de_acc}Faust öffne, soll {pname} {rng.choice(RISES_DE)}."
            elif case == 1:
                text = f"Wenn ich meine {side_de_acc}Faust öffne, soll {pname} {rng.choice(FALLS_DE)}."
                inv = True
            elif case == 2:
                text = f"Lass mich {pname} {rng.choice(NEUTRAL_DE)}, indem ich meine {side_de_acc}Faust öffne und schließe."
            elif case == 3:
                text = f"Wenn ich meine {side_de_acc}Faust schließe, soll {pname} {rng.choice(RISES_DE)}."
                inv = True
            else:
                text = f"Mit meiner {side_de_dat}Faust geschlossen soll {pname} {rng.choice(FALLS_DE)}."
        frame = ["I:map", "<route>", "S:hand.openness"]
        if side:
            frame.append(f"side:{side}")
        frame.append(f"T:param:{pid}")
        if inv:
            frame.append("INV")
        frame.append("</route>")
        rows.append({"id": f"z_fist_{k}", "edit_id": f"z_fist_{k}", "text": text, "register": "v12_fist", "lang": lang, "frame": frame, "bio": None})
    return rows


def make_all_finger_rows(rng: random.Random, n: int) -> list[dict]:
    rows = []
    for k in range(n):
        lang = "en" if rng.random() < 0.55 else "de"
        side = rng.choice(["left", "right"])
        want_chord = rng.random() < 0.72
        use_preset = rng.random() < 0.20
        side_en = SIDE_EN[side]
        side_de = SIDE_DE_DAT[side]
        if use_preset:
            if want_chord:
                text = (
                    f"Give my {side_en} hand the chord hand preset."
                    if lang == "en"
                    else f"Mach auf meiner {side_de} Hand das Chord-Hand-Preset an."
                )
                frame = ["I:preset", "preset:chord_hand", f"side:{side}"]
            else:
                pkind = rng.choice(["filter_hand", "pattern_hand"])
                lbl = pkind.replace("_", " ")
                text = (
                    f"Switch my {side_en} hand to the {lbl} preset."
                    if lang == "en"
                    else f"Aktiviere {lbl} als Preset für meine {SIDE_DE_F[side]} Hand."
                )
                frame = ["I:preset", f"preset:{pkind}", f"side:{side}"]
            rows.append({"id": f"z_af_{k}", "edit_id": f"z_af_{k}", "text": text, "register": "v12_allfinger", "lang": lang, "frame": frame, "bio": None})
            continue
        tgt = "T:midi.chord:" if want_chord else "T:midi.pattern:hi-hat pattern"
        if lang == "en":
            if want_chord:
                noun = rng.choice(["a chord", "chords", "its own chord", "different chords"])
                lead = rng.choice([
                    f"Make each finger on my {side_en} hand play {noun}.",
                    f"Every single finger of my {side_en} hand triggers {noun}.",
                    f"I want all five fingers on my {side_en} hand to fire {noun}.",
                    f"On my {side_en} hand assign every finger to {noun}.",
                    f"Turn each finger of my {side_en} hand into {noun}.",
                ])
            else:
                lead = rng.choice([
                    f"Every finger on my {side_en} hand plays a drum groove.",
                    f"Map each individual finger of my {side_en} hand to a hi-hat pattern.",
                ])
        else:
            if want_chord:
                lead = rng.choice([
                    f"Jeder einzelne Finger meiner {side_de} Hand soll ein Akkord sein.",
                    f"Auf meiner {side_de} Hand spielt jeder Finger einen eigenen Akkord.",
                    f"Alle fünf Finger meiner {side_de} Hand sollen Akkorde triggern.",
                    f"Leg auf jeden Finger an meiner {side_de} Hand einen Akkord.",
                ])
            else:
                lead = rng.choice([
                    f"Jeder Finger meiner {side_de} Hand startet ein Hi-Hat-Pattern.",
                    f"Alle Finger an meiner {side_de} Hand triggern einen Hi-Hat-Rhythmus.",
                ])
        frame = ["I:map"]
        for f in FINGERS:
            frame.extend(["<route>", f"S:hand.finger.{f}", f"side:{side}", tgt, "</route>"])
        rows.append({"id": f"z_af_{k}", "edit_id": f"z_af_{k}", "text": lead, "register": "v12_allfinger", "lang": lang, "frame": frame, "bio": None})
    return rows


def make_side_carry_rows(rng: random.Random, n: int) -> list[dict]:
    srcs_en = [
        ("hand.openness", "opening my {s} fist", "opening my hand", False),
        ("hand.spread", "spreading my {s} fingers", "spreading my fingers", False),
        ("hand.y", "raising my {s} hand", "moving my hand up and down", False),
        ("hand.x", "sliding my {s} hand sideways", "moving my hand left and right", False),
        ("hand.roll", "tilting my {s} hand", "twisting my hand", False),
        ("hand.depth", "pushing my {s} hand closer", "moving my hand forward", False),
    ]
    srcs_de = [
        ("hand.openness", "meine {sf} Faust öffne", "meine Hand öffne", False),
        ("hand.spread", "meine {sf} Finger spreize", "meine Finger spreize", False),
        ("hand.y", "meine {sf} Hand hebe", "meine Hand hoch und runter bewege", False),
        ("hand.x", "meine {sf} Hand zur Seite schiebe", "meine Hand nach links und rechts bewege", False),
        ("hand.roll", "meine {sf} Hand kippe", "meine Hand drehe", False),
        ("hand.depth", "meine {sf} Hand näher bringe", "meine Hand vor und zurück bewege", False),
    ]
    rows = []
    for k in range(n):
        lang = "en" if rng.random() < 0.55 else "de"
        side = rng.choice(["left", "right"])
        p1, pn1 = pick_param(rng, lang)
        p2, pn2 = pick_param(rng, lang, {p1})
        if lang == "en":
            s1, ph1, _, _ = rng.choice(srcs_en)
            s2, _, ph2, _ = rng.choice([x for x in srcs_en if x[0] != s1])
            ph1 = ph1.format(s=side)
            if rng.random() < 0.5:
                text = f"When I start {ph1}, adjust {pn1}, and by {ph2}, control {pn2}."
            else:
                text = f"Control {pn1} by {ph1} and tweak {pn2} by {ph2}."
        else:
            s1, ph1, _, _ = rng.choice(srcs_de)
            s2, _, ph2, _ = rng.choice([x for x in srcs_de if x[0] != s1])
            ph1 = ph1.format(sf=SIDE_DE_F[side])
            if rng.random() < 0.5:
                text = f"Wenn ich {ph1}, soll {pn1} reagieren, und wenn ich {ph2}, steuere {pn2}."
            else:
                text = f"Steuere {pn1}, indem ich {ph1}, und {pn2}, indem ich {ph2}."
        frame = [
            "I:map",
            "<route>", f"S:{s1}", f"side:{side}", f"T:param:{p1}", "</route>",
            "<route>", f"S:{s2}", f"side:{side}", f"T:param:{p2}", "</route>",
        ]
        rows.append({"id": f"z_sc_{k}", "edit_id": f"z_sc_{k}", "text": text, "register": "v12_sidecarry", "lang": lang, "frame": frame, "bio": None})
    return rows


def make_fanout_and_midi_rows(rng: random.Random, n: int) -> list[dict]:
    rows = []
    for k in range(n):
        lang = "en" if rng.random() < 0.55 else "de"
        kind = k % 4
        if kind == 0:
            # 3-target fan-out with optional pinch hold
            side = rng.choice(["left", "right"])
            p1, pn1 = pick_param(rng, lang)
            p2, pn2 = pick_param(rng, lang, {p1})
            p3, pn3 = pick_param(rng, lang, {p1, p2})
            pinch = rng.random() < 0.55
            move = rng.choice(["hand.x", "hand.y", "hand.roll", "hand.openness"])
            mv_en = {"hand.x": "drag horizontally", "hand.y": "move it up and down", "hand.roll": "turn it", "hand.openness": "open it"}[move]
            mv_de = {"hand.x": "seitlich ziehe", "hand.y": "hoch und runter bewege", "hand.roll": "drehe", "hand.openness": "öffne"}[move]
            if lang == "en":
                act = f"pinch with my {side} hand and {mv_en}" if pinch else f"use my {side} hand to {mv_en}"
                text = f"While I {act}, modulate {pn1}, {pn2} and {pn3} simultaneously."
            else:
                act = f"mit meiner {SIDE_DE_DAT[side]} Hand pinche und {mv_de}" if pinch else f"meine {SIDE_DE_F[side]} Hand {mv_de}"
                text = f"Während ich {act}, ändere gleichzeitig {pn1}, {pn2} und {pn3}."
            frame = ["I:map", "<route>"]
            if pinch:
                frame.extend(["G:hand.pinch", f"side:{side}"])
            frame.extend([f"S:{move}", f"side:{side}", f"T:param:{p1}", f"T:param:{p2}", f"T:param:{p3}", "</route>"])
        elif kind == 1:
            # Elliptical arp.style across 2 fingers
            f1, f2 = rng.sample(FINGERS, 2)
            st1, st2 = rng.sample(ARP_STYLES, 2)
            side = rng.choice(["left", "right", None])
            if lang == "en":
                s_en = f" on my {side} hand" if side else ""
                text = f"Set my {f1}{s_en} to arp style {st1} and my {f2} to {st2}."
            else:
                s_de = f" an meiner {SIDE_DE_DAT[side]} Hand" if side else ""
                text = f"Mein {FINGER_DE[f1]}{s_de} setzt beim Arpeggiator das Muster {st1} und mein {FINGER_DE[f2]} {st2}."
            sp1, sp2 = span(text, st1), span(text, st2)
            if not sp1 or not sp2:
                continue
            frame = ["I:map", "<route>", f"S:hand.finger.{f1}"]
            if side:
                frame.append(f"side:{side}")
            frame.extend(["T:midi.prop:arp.style", "VALUE", sp1, "</route>", "<route>", f"S:hand.finger.{f2}"])
            if side:
                frame.append(f"side:{side}")
            frame.extend(["T:midi.prop:arp.style", "VALUE", sp2, "</route>"])
        elif kind == 2:
            # Clean midi.pattern without VALUE
            f = rng.choice(FINGERS)
            side = rng.choice(["left", "right", None])
            pat_id, en_l, de_l = rng.choice(PATTERNS)
            pat_name = rng.choice(en_l if lang == "en" else de_l)
            if lang == "en":
                s_en = f" on my {side} hand" if side else ""
                text = f"Trigger the {pat_name} with my {f} finger{s_en}."
            else:
                s_de = f" an der {SIDE_DE_DAT[side]} Hand" if side else ""
                text = f"Mit dem {FINGER_DE[f]}{s_de} starte ich das {pat_name}."
            frame = ["I:map", "<route>", f"S:hand.finger.{f}"]
            if side:
                frame.append(f"side:{side}")
            frame.extend([f"T:midi.pattern:{pat_id}", "</route>"])
        else:
            # Lone macro name target
            m = rng.choice(MACROS)
            mname = f"macro {m}"
            side = rng.choice(["left", "right", None])
            src = rng.choice(["hand.y", "hand.openness", "hand.x", "hand.roll"])
            s_en = f"{side} " if side else ""
            s_de = f"{SIDE_DE_F[side]} " if side else ""
            dir_down = rng.random() < 0.45
            if lang == "en":
                verb = rng.choice(FALLS_EN if dir_down else RISES_EN)
                src_ph = {"hand.y": f"raise my {s_en}hand", "hand.openness": f"open my {s_en}hand", "hand.x": f"move my {s_en}hand right", "hand.roll": f"turn my {s_en}hand right"}[src]
                text = f"When I {src_ph}, {mname} {verb}."
            else:
                verb = rng.choice(FALLS_DE if dir_down else RISES_DE)
                src_ph = {"hand.y": f"meine {s_de}Hand hebe", "hand.openness": f"meine {s_de}Hand öffne", "hand.x": f"meine {s_de}Hand nach rechts bewege", "hand.roll": f"meine {s_de}Hand nach rechts drehe"}[src]
                text = f"Wenn ich {src_ph}, soll {mname} {verb}."
            sp = span(text, mname)
            if not sp:
                continue
            frame = ["I:map", "<route>", f"S:{src}"]
            if side:
                frame.append(f"side:{side}")
            frame.extend(["T:param:macro", "PNAME", sp])
            if dir_down:
                frame.append("INV")
            frame.append("</route>")
        rows.append({"id": f"z_fm_{k}", "edit_id": f"z_fm_{k}", "text": text, "register": "v12_fanmidi", "lang": lang, "frame": frame, "bio": None})
    return rows


def make_roll_and_freeze_rows(rng: random.Random, n: int) -> list[dict]:
    rows = []
    for k in range(n):
        lang = "en" if rng.random() < 0.55 else "de"
        if k % 2 == 0:
            # Roll left/right direction
            side = rng.choice(["left", "right", None])
            pinch = rng.random() < 0.5
            pid, pname = pick_param(rng, lang)
            turn_left = rng.random() < 0.55
            target_rises = rng.random() < 0.5
            inv = (turn_left and target_rises) or (not turn_left and not target_rises)
            if lang == "en":
                s_en = f"with my {side} hand " if side else ""
                p_en = "pinch and " if pinch else ""
                dir_en = "to the left" if turn_left else "to the right"
                verb = rng.choice(RISES_EN if target_rises else FALLS_EN)
                text = f"When I {p_en}rotate {s_en}{dir_en}, the {pname} {verb}."
            else:
                s_de = f"mit der {SIDE_DE_DAT[side]} Hand " if side else ""
                p_de = "pinche und " if pinch else ""
                dir_de = "nach links" if turn_left else "nach rechts"
                verb = rng.choice(RISES_DE if target_rises else FALLS_DE)
                text = f"Wenn ich {s_de}{p_de}{dir_de} drehe, soll {pname} {verb}."
            frame = ["I:map", "<route>"]
            if pinch:
                frame.append("G:hand.pinch")
                if side:
                    frame.append(f"side:{side}")
            frame.append("S:hand.roll")
            if side:
                frame.append(f"side:{side}")
            frame.append(f"T:param:{pid}")
            if inv:
                frame.append("INV")
            frame.append("</route>")
        else:
            # Freeze / effect toggle disambiguation (T:toggle:*, NOT hold:freeze)
            eff, en_l, de_l = rng.choice(TOGGLE_EFFECTS)
            ename = rng.choice(en_l if lang == "en" else de_l)
            f = rng.choice(FINGERS)
            side = rng.choice(["left", "right", None])
            mode = rng.choice(["toggle", "momentary"])
            if lang == "en":
                s_en = f" on my {side} hand" if side else ""
                if mode == "momentary":
                    text = f"Hold my {f}{s_en} up to turn {ename} on."
                else:
                    text = f"Lifting my {f}{s_en} toggles {ename} on and off."
            else:
                s_de = f" an der {SIDE_DE_DAT[side]} Hand" if side else ""
                if mode == "momentary":
                    text = f"Solange mein {FINGER_DE[f]}{s_de} hochzeigt, ist {ename} eingeschaltet."
                else:
                    text = f"Wenn ich den {FINGER_DE_ACC[f]}{s_de} hebe, schalte ich {ename} an."
            frame = ["I:map", "<route>", f"S:hand.finger.{f}"]
            if side:
                frame.append(f"side:{side}")
            frame.extend([f"T:toggle:{eff}", f"mode:{mode}", "</route>"])
        rows.append({"id": f"z_rf_{k}", "edit_id": f"z_rf_{k}", "text": text, "register": "v12_rollfreeze", "lang": lang, "frame": frame, "bio": None})
    return rows


def main() -> None:
    rng = random.Random(20261226)
    if DST.exists():
        shutil.rmtree(DST)
    DST.mkdir(parents=True)
    # Copy all untouched splits and metadata from ds-v11c
    for f in SRC.iterdir():
        if f.name == "train_cat.jsonl":
            continue
        shutil.copy2(f, DST / f.name)

    # Collect ds-v11c frame vocabulary so zero out-of-vocab tokens are introduced
    vocab = set()
    for f in SRC.glob("*.jsonl"):
        for line in open(f):
            vocab.update(t for t in json.loads(line)["frame"] if isinstance(t, str))

    ev_words, ev_grams = load_eval_filter()
    candidates = (
        make_fist_rows(rng, 2200)
        + make_all_finger_rows(rng, 1600)
        + make_side_carry_rows(rng, 2400)
        + make_fanout_and_midi_rows(rng, 2000)
        + make_roll_and_freeze_rows(rng, 1400)
    )
    kept, leaked, oov = [], 0, 0
    for r in candidates:
        bad = [t for t in r["frame"] if isinstance(t, str) and t not in vocab]
        if bad:
            oov += 1
            continue
        if is_leaked(r["text"], ev_words, ev_grams, ratio_cap=0.60):
            leaked += 1
            continue
        kept.append(r)

    base_rows = [json.loads(l) for l in open(SRC / "train_cat.jsonl")]
    # Add new targeted rows twice (matching v11's stage-6..8 upweighting)
    merged = base_rows + kept + kept
    rng.shuffle(merged)
    with open(DST / "train_cat.jsonl", "w") as w:
        for r in merged:
            w.write(json.dumps(r, ensure_ascii=False) + "\n")

    stats = {
        "base_train_cat": len(base_rows),
        "candidates": len(candidates),
        "oov_dropped": oov,
        "leaked_dropped": leaked,
        "aug_kept": len(kept),
        "aug_added_2x": len(kept) * 2,
        "total_train_cat": len(merged),
    }
    (DST / "augment_v12.json").write_text(json.dumps(stats, indent=2))
    print(json.dumps(stats, indent=2))


if __name__ == "__main__":
    main()
