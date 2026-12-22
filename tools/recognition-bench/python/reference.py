"""Write reference values from ONNX Runtime to reference/faces.tsv and reference/scenes.tsv.

The input is a generated pixel pattern, so no image file is involved. The resize
is implemented here instead of using Pillow so that it matches, bit for bit, the
`image` crate that the Rust program uses (imageops::resize with
FilterType::Triangle on 8-bit RGB).

Usage: .venv/bin/python -I python/reference.py
"""

from pathlib import Path

import numpy as np
import onnxruntime

ROOT = Path(__file__).resolve().parent.parent
WIDTH, HEIGHT = 512, 384
FACE_INPUTS = (320, 416, 512)
STRIDES = (8, 16, 32)
BEST_CELLS = 3
SCENE_SIZE = 224
SCENE_OUTPUTS = 8
NATURE_CLASSES = [970, 972, 974, 975, 976, 977, 978, 979, 980]
MOBILENET_MEAN = (0.485, 0.456, 0.406)
MOBILENET_STD = (0.229, 0.224, 0.225)
TINYCLIP_MEAN = (0.48145466, 0.4578275, 0.40821073)
TINYCLIP_STD = (0.26862954, 0.26130258, 0.27577711)
TINYCLIP_SCALE = 100.0
NATURE_GROUPS = ("nature", "city", "people", "other")
MOTIFS = ("mountain", "beach", "city", "water", "forest", "animal", "food", "sunset")

PATTERN = (
    "# Input: RGB8 image 512x384, byte i of the row-major interleaved buffer "
    "(i = (y*512+x)*3+channel, channel 0=R 1=G 2=B) is (i*7919) mod 256."
)
RESIZE = (
    "# Resize: image 0.25 FilterType::Triangle (vertical pass in f32, horizontal pass, "
    "then clamp and round to u8)."
)


def pattern():
    index = np.arange(WIDTH * HEIGHT * 3, dtype=np.uint64)
    return (index * 7919 % 256).astype(np.uint8).reshape(HEIGHT, WIDTH, 3)


def resample(values, size):
    """Triangle filter along axis 0, all arithmetic in f32 like image's sample.rs."""
    f32 = np.float32
    length = values.shape[0]
    ratio = f32(length) / f32(size)
    scale = max(ratio, f32(1.0))
    out = np.empty((size, *values.shape[1:]), np.float32)
    for index in range(size):
        centre = (f32(index) + f32(0.5)) * ratio
        left = min(max(int(np.floor(centre - scale)), 0), length - 1)
        right = min(max(int(np.ceil(centre + scale)), left + 1), length)
        centre = centre - f32(0.5)
        weights = []
        total = f32(0.0)
        for source in range(left, right):
            distance = abs((f32(source) - centre) / scale)
            weight = f32(1.0) - distance if distance < f32(1.0) else f32(0.0)
            weights.append(weight)
            total += weight
        line = np.zeros(values.shape[1:], np.float32)
        for source, weight in zip(range(left, right), weights):
            line += values[source] * (weight / total)
        out[index] = line
    return out


def resize_exact(image, width, height):
    """image::imageops::resize(.., Triangle): a same-size request is a plain copy."""
    if image.shape[:2] == (height, width):
        return image.copy()
    rows = resample(image.astype(np.float32), height)
    both = resample(rows.transpose(1, 0, 2), width).transpose(1, 0, 2)
    both = np.clip(both, 0.0, 255.0)
    # Rust rounds halves away from zero, np.rint would round them to even.
    whole = np.floor(both)
    return (whole + (both - whole >= 0.5)).astype(np.uint8)


def face_tensor(image, size):
    """YuNet: fit into size x size, top left, zero padding, BGR, raw 0..255."""
    height, width = image.shape[:2]
    # image's resize_dimensions: f64 ratio, halves rounded away from zero.
    ratio = min(size / width, size / height)
    new_width, new_height = (max(int(np.floor(side * ratio + 0.5)), 1) for side in (width, height))
    resized = resize_exact(image, new_width, new_height)
    tensor = np.zeros((1, 3, size, size), np.float32)
    tensor[0, :, :new_height, :new_width] = resized[:, :, ::-1].transpose(2, 0, 1)
    return tensor


def scene_tensor(image, mean, std):
    """Whole image squashed to 224x224, RGB, (value / 255 - mean) / std in f32."""
    resized = resize_exact(image, SCENE_SIZE, SCENE_SIZE).astype(np.float32)
    values = (resized / np.float32(255.0) - np.float32(mean)) / np.float32(std)
    return values.transpose(2, 0, 1)[None].astype(np.float32)


def softmax(logits):
    exponent = np.exp(logits.astype(np.float64) - logits.max())
    return exponent / exponent.sum()


def session(name):
    options = onnxruntime.SessionOptions()
    options.intra_op_num_threads = 1
    # YuNet's file declares a fixed output shape; other input sizes only warn.
    options.log_severity_level = 3
    # Higher levels fuse DequantizeLinear + MatMul into MatMulNBits, whose result
    # differs by about 2e-3 from the plain graph that tract computes.
    options.graph_optimization_level = onnxruntime.GraphOptimizationLevel.ORT_ENABLE_BASIC
    return onnxruntime.InferenceSession(
        str(ROOT / "models" / name), options, providers=["CPUExecutionProvider"]
    )


def number(value):
    return f"{float(value):.9g}"


def faces(image):
    model = session("face_detection_yunet_2026may.onnx")
    names = [output.name for output in model.get_outputs()]
    lines = [
        "# YuNet 2026may, ONNX Runtime. Compare the values of the listed cell (row * (input/stride)"
        " + column), do not re-rank. Tolerance 0.01.",
        PATTERN,
        RESIZE,
        "# Tensor: aspect-preserving resize into input x input, top left, rest 0, NCHW, BGR, raw"
        " 0..255. cls/obj/bbox are raw outputs, score = sqrt(clamp01(cls) * clamp01(obj)).",
        "# columns: input\tstride\trank\tcell\tscore\tcls\tobj\tbbox0\tbbox1\tbbox2\tbbox3",
    ]
    for size in FACE_INPUTS:
        tensor = face_tensor(image, size)
        outputs = dict(zip(names, model.run(None, {model.get_inputs()[0].name: tensor})))
        for stride in STRIDES:
            cls = outputs[f"cls_{stride}"].reshape(-1)
            obj = outputs[f"obj_{stride}"].reshape(-1)
            box = outputs[f"bbox_{stride}"].reshape(-1, 4)
            score = np.sqrt(np.clip(cls, 0, 1) * np.clip(obj, 0, 1))
            best = np.argsort(-score, kind="stable")[:BEST_CELLS]
            for rank, cell in enumerate(best):
                values = [score[cell], cls[cell], obj[cell], *box[cell]]
                lines.append(
                    "\t".join([str(size), str(stride), str(rank), str(cell), *map(number, values)])
                )
    return lines


def run_scene(name, tensor):
    model = session(name)
    return model.run(None, {model.get_inputs()[0].name: tensor})[0].reshape(-1)


def scenes(image):
    logits = run_scene("mobilenetv4-int8.onnx", scene_tensor(image, MOBILENET_MEAN, MOBILENET_STD))
    mobilenet_nature = softmax(logits)[NATURE_CLASSES].sum()

    embedding = run_scene(
        "tinyclip-vision-int8.onnx", scene_tensor(image, TINYCLIP_MEAN, TINYCLIP_STD)
    )
    text = np.fromfile(ROOT / "models" / "scene-text.bin", "<f4").reshape(-1, embedding.size)
    rows = (ROOT / "models" / "scene-classes.tsv").read_text(encoding="utf-8").splitlines()
    if len(rows) != len(text):
        raise SystemExit("scene-text.bin and scene-classes.tsv do not match")
    groups = np.array([row.split("\t")[0] for row in rows])
    logits_text = TINYCLIP_SCALE * (text @ embedding)
    # The nature value keeps its own prompt set; motif prompts must not dilute it.
    legacy = np.isin(groups, NATURE_GROUPS)
    tinyclip_nature = softmax(logits_text[legacy])[groups[legacy] == "nature"].sum()
    motif_scores = [
        softmax(
            np.array([logits_text[groups == f"{motif}_{side}"].max() for side in ("pos", "neg")])
        )[0]
        for motif in MOTIFS
    ]

    lines = [
        "# Scene models (packed int8 files), ONNX Runtime. Tolerance 0.01.",
        PATTERN,
        RESIZE,
        "# Tensor: whole image squashed to 224x224, NCHW, RGB, (u8/255 - mean) / std. mobilenetv4"
        " mean 0.485 0.456 0.406 std 0.229 0.224 0.225; tinyclip mean 0.48145466 0.4578275"
        " 0.40821073 std 0.26862954 0.26130258 0.27577711.",
        "# nature: mobilenetv4 = softmax over 1000 logits, sum of classes 970 972 974..980;"
        " tinyclip = softmax(100 * text . embedding) over the prompts of the groups nature city"
        " people other, sum of group nature.",
        "# out0..out7: first 8 logits (mobilenetv4) or first 8 embedding values (tinyclip).",
        "# tinyclip_scores: nature as above, then per motif (mountain beach city water forest animal"
        " food sunset) softmax(100 * [best pos, best neg] similarity), share of pos.",
        "# columns: model\tnature\tout0\tout1\tout2\tout3\tout4\tout5\tout6\tout7",
    ]
    for model, nature_share, values in (
        ("mobilenetv4", mobilenet_nature, logits),
        ("tinyclip", tinyclip_nature, embedding),
    ):
        row = [model, *map(number, [nature_share, *values[:SCENE_OUTPUTS]])]
        lines.append("\t".join(row))
    lines.append("\t".join(["tinyclip_scores", *map(number, [tinyclip_nature, *motif_scores])]))
    return lines


def main():
    image = pattern()
    out = ROOT / "reference"
    out.mkdir(exist_ok=True)
    for name, lines in (("faces.tsv", faces(image)), ("scenes.tsv", scenes(image))):
        (out / name).write_text("\n".join(lines) + "\n", encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
