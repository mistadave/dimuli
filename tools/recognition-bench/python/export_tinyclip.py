"""Export the TinyCLIP ViT-8M/16 image encoder and precompute the prompt embeddings.

The checkpoint uses the layout of the `transformers` CLIPModel. The few modules
are written out here (module names match the checkpoint keys, loading is strict)
so that `transformers` is not needed. The text encoder runs only here.

With --text-only the image encoder is not exported: only the two text files are
written, from weights and tokenizer whose checksums match ../models.sha256.

Writes into --out-dir:
  tinyclip-vision-fp32.onnx  image encoder, output: L2-normalised 512-d embedding
  scene-text.bin             prompts x 512 L2-normalised f32, little endian
  scene-classes.tsv          "group<TAB>prompt" per row, same order as scene-text.bin
"""

import argparse
import hashlib
import json
import shutil
from pathlib import Path

import numpy as np
import torch
from safetensors.torch import load_file
from tokenizers import Tokenizer
from torch import nn

WIDTH = 256
HEADS = 4
MLP_WIDTH = 1024
VISION_LAYERS = 10
TEXT_LAYERS = 3
EMBEDDING = 512
PATCH = 16
PATCHES = (224 // PATCH) ** 2
VOCABULARY = 49408
TEXT_POSITIONS = 77
# Must match the groups of the Rust parser (recognition/scenes.rs). The first four
# are the fixed prompt set of the nature value, then one pair per motif.
MOTIFS = ("mountain", "beach", "city", "water", "forest", "animal", "food", "sunset")
GROUPS = ("nature", "city", "people", "other") + tuple(
    f"{motif}_{side}" for motif in MOTIFS for side in ("pos", "neg")
)
MAX_PROMPTS = 256
ROOT = Path(__file__).resolve().parent.parent
TEXT_FILES = ("scene-text.bin", "scene-classes.tsv")


class Attention(nn.Module):
    def __init__(self):
        super().__init__()
        self.k_proj = nn.Linear(WIDTH, WIDTH)
        self.v_proj = nn.Linear(WIDTH, WIDTH)
        self.q_proj = nn.Linear(WIDTH, WIDTH)
        self.out_proj = nn.Linear(WIDTH, WIDTH)

    def forward(self, x, length, mask):
        head = WIDTH // HEADS

        def split(values):
            # Constant sizes keep Shape operators out of the exported graph.
            return values.reshape(1, length, HEADS, head).transpose(1, 2)

        query, key, value = split(self.q_proj(x)), split(self.k_proj(x)), split(self.v_proj(x))
        weights = query @ key.transpose(-1, -2) * head**-0.5
        if mask is not None:
            weights = weights + mask
        joined = (weights.softmax(dim=-1) @ value).transpose(1, 2).reshape(1, length, WIDTH)
        return self.out_proj(joined)


class Mlp(nn.Module):
    def __init__(self):
        super().__init__()
        self.fc1 = nn.Linear(WIDTH, MLP_WIDTH)
        self.fc2 = nn.Linear(MLP_WIDTH, WIDTH)

    def forward(self, x):
        return self.fc2(nn.functional.gelu(self.fc1(x)))


class Layer(nn.Module):
    def __init__(self):
        super().__init__()
        self.self_attn = Attention()
        self.layer_norm1 = nn.LayerNorm(WIDTH, eps=1e-5)
        self.mlp = Mlp()
        self.layer_norm2 = nn.LayerNorm(WIDTH, eps=1e-5)

    def forward(self, x, length, mask):
        x = x + self.self_attn(self.layer_norm1(x), length, mask)
        return x + self.mlp(self.layer_norm2(x))


class Encoder(nn.Module):
    def __init__(self, layers):
        super().__init__()
        self.layers = nn.ModuleList(Layer() for _ in range(layers))

    def forward(self, x, length, mask=None):
        for layer in self.layers:
            x = layer(x, length, mask)
        return x


class VisionEmbeddings(nn.Module):
    def __init__(self):
        super().__init__()
        self.class_embedding = nn.Parameter(torch.zeros(WIDTH))
        self.patch_embedding = nn.Conv2d(3, WIDTH, PATCH, stride=PATCH, bias=False)
        self.position_embedding = nn.Embedding(PATCHES + 1, WIDTH)

    def forward(self, pixels):
        patches = self.patch_embedding(pixels).reshape(1, WIDTH, PATCHES).transpose(1, 2)
        classes = self.class_embedding.reshape(1, 1, WIDTH)
        return torch.cat([classes, patches], dim=1) + self.position_embedding.weight.unsqueeze(0)


class VisionModel(nn.Module):
    def __init__(self):
        super().__init__()
        self.embeddings = VisionEmbeddings()
        # The typo is part of the checkpoint key.
        self.pre_layrnorm = nn.LayerNorm(WIDTH, eps=1e-5)
        self.encoder = Encoder(VISION_LAYERS)
        self.post_layernorm = nn.LayerNorm(WIDTH, eps=1e-5)


class TextEmbeddings(nn.Module):
    def __init__(self):
        super().__init__()
        self.token_embedding = nn.Embedding(VOCABULARY, WIDTH)
        self.position_embedding = nn.Embedding(TEXT_POSITIONS, WIDTH)


class TextModel(nn.Module):
    def __init__(self):
        super().__init__()
        self.embeddings = TextEmbeddings()
        self.encoder = Encoder(TEXT_LAYERS)
        self.final_layer_norm = nn.LayerNorm(WIDTH, eps=1e-5)


class Clip(nn.Module):
    def __init__(self):
        super().__init__()
        self.logit_scale = nn.Parameter(torch.zeros(()))
        self.vision_model = VisionModel()
        self.text_model = TextModel()
        self.visual_projection = nn.Linear(WIDTH, EMBEDDING, bias=False)
        self.text_projection = nn.Linear(WIDTH, EMBEDDING, bias=False)

    def text(self, ids):
        length = len(ids)
        model = self.text_model
        x = model.embeddings.token_embedding(torch.tensor([ids]))
        x = x + model.embeddings.position_embedding.weight[:length]
        causal = torch.full((length, length), float("-inf")).triu(1)
        x = model.final_layer_norm(model.encoder(x, length, causal))
        # CLIP pools at the end-of-text token, which has the highest id.
        pooled = x[0, ids.index(max(ids))]
        return nn.functional.normalize(self.text_projection(pooled), dim=-1)


class ImageEncoder(nn.Module):
    def __init__(self, clip):
        super().__init__()
        self.vision_model = clip.vision_model
        self.visual_projection = clip.visual_projection

    def forward(self, pixels):
        model = self.vision_model
        x = model.pre_layrnorm(model.embeddings(pixels))
        x = model.encoder(x, PATCHES + 1)
        embedding = self.visual_projection(model.post_layernorm(x[:, 0]))
        return embedding / embedding.pow(2).sum(dim=-1, keepdim=True).sqrt()


def load(path):
    state = load_file(path)
    # Constant index buffers of older transformers versions, not weights.
    for name in [key for key in state if key.endswith(".position_ids")]:
        del state[name]
    clip = Clip()
    clip.load_state_dict(state, strict=True)
    return clip.eval()


def verify(path, name):
    """Stops unless the file has the checksum recorded for `name` in models.sha256."""
    for line in (ROOT / "models.sha256").read_text(encoding="utf-8").splitlines():
        fields = line.split()
        if len(fields) == 2 and fields[1] == name:
            if hashlib.sha256(Path(path).read_bytes()).hexdigest() == fields[0]:
                return
            raise SystemExit(f"checksum mismatch: {name}")
    raise SystemExit(f"models.sha256 has no entry for {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--weights", required=True, help="model.safetensors")
    parser.add_argument("--tokenizer", required=True, help="tokenizer.json")
    parser.add_argument("--prompts", required=True, help="prompts.json")
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--text-only", action="store_true", help="write only the text files")
    parser.add_argument("--copy-to", help="also copy the text files into this directory")
    args = parser.parse_args()

    if args.text_only:
        verify(args.weights, "source/tinyclip/model.safetensors")
        verify(args.tokenizer, "source/tinyclip/tokenizer.json")
    torch.set_num_threads(1)
    clip = load(args.weights)
    tokenizer = Tokenizer.from_file(args.tokenizer)
    prompts = json.loads(Path(args.prompts).read_text(encoding="utf-8"))
    if tuple(prompts) != GROUPS:
        raise SystemExit(f"prompts.json must contain the groups {GROUPS} in this order")
    if not all(prompts.values()) or sum(map(len, prompts.values())) > MAX_PROMPTS:
        raise SystemExit(f"every group needs prompts, at most {MAX_PROMPTS} in total")

    rows = []
    embeddings = []
    with torch.no_grad():
        for group, texts in prompts.items():
            for prompt in texts:
                ids = tokenizer.encode(prompt).ids
                if not 2 <= len(ids) <= TEXT_POSITIONS:
                    raise SystemExit(f"prompt has an unusable token count: {prompt}")
                rows.append(f"{group}\t{prompt}\n")
                embeddings.append(clip.text(ids).numpy())

    out = Path(args.out_dir)
    np.stack(embeddings).astype("<f4").tofile(out / "scene-text.bin")
    (out / "scene-classes.tsv").write_text("".join(rows), encoding="utf-8", newline="\n")
    if not args.text_only:
        torch.onnx.export(
            ImageEncoder(clip).eval(),
            (torch.zeros(1, 3, 224, 224),),
            str(out / "tinyclip-vision-fp32.onnx"),
            opset_version=17,
            input_names=["image"],
            output_names=["embedding"],
            dynamo=False,
        )
    if args.copy_to:
        for name in TEXT_FILES:
            shutil.copyfile(out / name, Path(args.copy_to) / name)


if __name__ == "__main__":
    main()
