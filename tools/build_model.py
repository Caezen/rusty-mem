"""Builds assets/potion-base-8M.bin from the original model, and the test fixtures.

Needs: pip install model2vec
Run:   python tools/build_model.py

File layout (little endian): magic "RMEMB001", u32 rows, u32 dims, u32 vocab_bytes,
then per row (sorted by token bytes): u32 token end offset, f32 scale; the token
bytes joined together; and rows * dims signed 8-bit weights.
"""
import json
import struct
from pathlib import Path

import numpy as np
from model2vec import StaticModel

MODEL = "minishlab/potion-base-8M"
REVISION = "bf8b056651a2c21b8d2565580b8569da283cab23"
ROOT = Path(__file__).resolve().parent.parent
SAMPLES = [
    "Fixed the login page timing out after the session expired",
    "Why does the build fail on Windows?",
    "Café naïve façade: ÅNGSTRÖM résumé",
    "fn main() { println!(\"hello_world\"); } // v2.10.3",
    "C:\\Users\\example\\project\\src\\main.rs:42",
    "日本語のテキスト mixed with English",
    "emoji 🎉 and zero\u200bwidth and tab\tnewline\n",
    "antidisestablishmentarianism",
    "x" * 120 + " short",
    "!!! ??? ...",
    "ﬁle Straße İstanbul ΣΊΣΥΦΟΣ",
]


def main():
    from huggingface_hub import snapshot_download

    model = StaticModel.from_pretrained(snapshot_download(MODEL, revision=REVISION, allow_patterns=["*.json", "*.safetensors", "README.md"]))
    weights = model.embedding.astype(np.float32)
    vocab = model.tokenizer.get_vocab()
    order = sorted(vocab.items(), key=lambda kv: kv[0].encode())
    scale = np.abs(weights).max(axis=1) / 127
    scale[scale == 0] = 1.0
    quant = np.round(weights / scale[:, None]).astype(np.int8)
    ids = [i for _, i in order]
    blob, ends = b"", []
    parts = []
    size = 0
    for token, _ in order:
        raw = token.encode()
        parts.append(raw)
        size += len(raw)
        ends.append(size)
    blob = b"".join(parts)
    out = ROOT / "assets" / "potion-base-8M.bin"
    out.parent.mkdir(exist_ok=True)
    with open(out, "wb") as f:
        f.write(b"RMEMB001" + struct.pack("<III", len(ids), weights.shape[1], len(blob)))
        for end, i in zip(ends, ids):
            f.write(struct.pack("<If", end, float(scale[i])))
        f.write(blob)
        f.write(quant[ids].tobytes())
    fixtures = []
    for text in SAMPLES:
        v = np.asarray(model.encode(text), dtype=np.float32)
        fixtures.append({"text": text, "vector": [round(float(x), 5) for x in v]})
    (ROOT / "tests" / "embed_fixtures.json").write_text(json.dumps(fixtures), encoding="utf-8")
    print(out, out.stat().st_size)


if __name__ == "__main__":
    main()
