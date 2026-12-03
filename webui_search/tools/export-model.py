"""Writes model/potion-base-4M.wuie, the model webui_search loads, and tests/fixtures/reference.json, the vectors its tests
compare against. Run once when the model changes, with model2vec and numpy installed:

    python tools/export-model.py

The file is: b"WUIE", then little-endian u32 format version (1), dims, rows, and vocabulary byte length; a f32 scale per
row; the rows as i8 (each row is its f32 values divided by its scale); then the vocabulary, one token per line in id
order. Row i is token i's vector.
"""
import json
import struct
from pathlib import Path

import numpy as np
from model2vec import StaticModel

MODEL = "minishlab/potion-base-4M"
HERE = Path(__file__).resolve().parent.parent

model = StaticModel.from_pretrained(MODEL)
assert model.weights is None and model.token_mapping is None
embedding = model.embedding.astype(np.float32)
rows, dims = embedding.shape
scales = (np.abs(embedding).max(axis=1) / 127).astype(np.float32)
scales[scales == 0] = 1
quantized = np.round(embedding / scales[:, None]).clip(-127, 127).astype(np.int8)
vocab = sorted(model.tokenizer.get_vocab().items(), key=lambda item: item[1])
assert [i for _, i in vocab] == list(range(rows))
vocab_bytes = "\n".join(token for token, _ in vocab).encode("utf-8")
with open(HERE / "model" / "potion-base-4M.wuie", "wb") as out:
    out.write(b"WUIE")
    out.write(struct.pack("<IIII", 1, dims, rows, len(vocab_bytes)))
    out.write(scales.astype("<f4").tobytes())
    out.write(quantized.tobytes())
    out.write(vocab_bytes)

# Reference vectors from the same 8-bit weights, so the Rust encoder must match them closely.
model.embedding = quantized.astype(np.float32) * scales[:, None]
sentences = [
    "How do I compress a video so I can email it?",
    "Café résumé, it's HEIC-to-JPG!",
    "Run scripts and answer their prompts",
    "Supercalifragilisticexpialidocious tokens split into pieces",
    "日本語 text mixed in",
]
reference = [{"text": s, "tokens": model.tokenize([s])[0], "vector": model.encode([s])[0].round(6).tolist()} for s in sentences]
(HERE / "tests" / "fixtures" / "reference.json").write_text(json.dumps(reference, ensure_ascii=False))
print(f"{rows} tokens, {dims} dims")
