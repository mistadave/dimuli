"""Store large float32 weights of an ONNX file as int8 plus DequantizeLinear.

This is a storage format only: the runtime turns the weights back into float32
when it loads the model, so the file shrinks to about a quarter while the
compute cost stays the same. Quantisation is symmetric, one scale per channel:
axis 0 for 4-d (convolution) weights, the last axis for everything else.
"""

import argparse

import numpy as np
import onnx
from onnx import helper, numpy_helper

MIN_VALUES = 2048


def pack(model):
    graph = model.graph
    nodes = []
    initializers = []
    for initializer in graph.initializer:
        values = numpy_helper.to_array(initializer)
        if values.dtype != np.float32 or values.size < MIN_VALUES:
            initializers.append(initializer)
            continue
        if not np.isfinite(values).all():
            raise SystemExit(f"non-finite weight in {initializer.name}")
        axis = 0 if values.ndim == 4 else values.ndim - 1
        others = tuple(i for i in range(values.ndim) if i != axis)
        peak = np.abs(values).max(axis=others, keepdims=True)
        scale = np.where(peak > 0, peak / 127.0, 1.0).astype(np.float32)
        quantised = np.clip(np.rint(values / scale), -127, 127).astype(np.int8)
        flat = scale.reshape(-1)
        names = [f"{initializer.name}_{suffix}" for suffix in ("int8", "scale", "zero")]
        for name, array in zip(names, (quantised, flat, np.zeros(flat.shape, np.int8))):
            initializers.append(numpy_helper.from_array(array, name))
        nodes.append(
            helper.make_node(
                "DequantizeLinear",
                names,
                [initializer.name],
                name=f"{initializer.name}_dequantize",
                axis=axis,
            )
        )
    del graph.initializer[:]
    graph.initializer.extend(initializers)
    # Graph nodes must stay in topological order: dequantise before first use.
    nodes.extend(graph.node)
    del graph.node[:]
    graph.node.extend(nodes)
    return model


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", help="float32 ONNX file")
    parser.add_argument("target", help="packed ONNX file")
    args = parser.parse_args()

    model = pack(onnx.load(args.source))
    onnx.checker.check_model(model)
    onnx.save(model, args.target)


if __name__ == "__main__":
    main()
