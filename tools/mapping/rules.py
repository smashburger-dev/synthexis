"""Decode-time rules by name, applied to a predicted frame (flat tokens with
pointer spans as =text) in the given order.

  import rules; frame = rules.apply(frame, text, "conv,pronoun")

conv:    Noa's label conventions (conventions.py) on the prediction, so a
         reading the labels would rewrite is rewritten the same way
         (pinch next to a movement is a hold, fingers shown together are
         one finger state, closing the fist is openness inverted).
pinch, pronoun: normalize.py.
"""

import conventions
import normalize


def dedup(frame: list) -> list:
    """Drop exact duplicate routes inside an I:map frame (preserves order)."""
    if not frame or frame[0] != "I:map":
        return frame
    head, rts, tail, cur = [], [], [], None
    for t in frame:
        if t == "<route>":
            cur = []
        elif t == "</route>" and cur is not None:
            rts.append(cur)
            cur = None
        elif cur is not None:
            cur.append(t)
        elif rts:
            tail.append(t)
        else:
            head.append(t)
    if cur is not None:
        rts.append(cur)
    seen, kept = set(), []
    for r in rts:
        k = tuple(t if isinstance(t, str) else tuple(t) for t in r)
        if k not in seen:
            seen.add(k)
            kept.append(r)
    out = list(head)
    for r in kept:
        out.append("<route>")
        out.extend(r)
        out.append("</route>")
    return out + tail


def nopatval(frame: list) -> list:
    """Drop spurious VALUE tokens on routes whose only targets are T:midi.pattern:*."""
    if not frame or frame[0] != "I:map":
        return frame
    out, cur = [], None
    for t in frame:
        if t == "<route>":
            cur = []
            out.append(t)
        elif t == "</route>" and cur is not None:
            tgts = [x for x in cur if isinstance(x, str) and x.startswith("T:")]
            if tgts and all(x.startswith("T:midi.pattern") for x in tgts):
                cleaned, i = [], 0
                while i < len(cur):
                    if cur[i] == "VALUE":
                        i += 2 if i + 1 < len(cur) and isinstance(cur[i + 1], str) and cur[i + 1].startswith("=") else 1
                        continue
                    cleaned.append(cur[i])
                    i += 1
                cur = cleaned
            out.extend(cur)
            out.append(t)
            cur = None
        elif cur is not None:
            cur.append(t)
        else:
            out.append(t)
    return out


def apply(frame: list, text: str, names: str) -> list:
    frame = list(frame)
    for name in filter(None, names.split(",")):
        if name == "conv":
            conventions.pinch_gate(frame)
            frame = conventions.finger_state(frame, text) or frame
            frame = conventions.fold(frame) or frame
        elif name == "dedup":
            frame = dedup(frame)
        elif name == "nopatval":
            frame = nopatval(frame)
        else:
            frame = normalize.apply(frame, rules=(name,))
    return frame
