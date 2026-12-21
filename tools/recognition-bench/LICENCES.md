# Model licences and provenance

For requirement D-01 (free licences only) the licence of the model weights counts; restrictions on the training images do not exclude a model (owner decision D-24, 2026-12-21).

Checksums of all files are in `models.sha256`.

## YuNet (face detection)

- Source: <https://github.com/opencv/opencv_zoo/tree/26cc381e4d2594bb9f47a26eb8fd96c94a13660d/models/face_detection_yunet>, file `face_detection_yunet_2026may.onnx`, used unchanged
- Licence of the weights: MIT (`LICENSE` in that directory, Copyright (c) 2020 Shiqi Yu)
- Training data: WIDER FACE, according to the training code `libfacedetection.train`. Its terms are reported as CC BY-NC-ND 4.0 by the Hugging Face dataset card; this is a secondary source, no official licence page was found (unconfirmed)

## MobileNetV4-small (scene prefilter)

- Source: <https://huggingface.co/timm/mobilenetv4_conv_small.e2400_r224_in1k/tree/331fb803779522b685cf942e15f914fb6741c1eb>, file `model.safetensors`
- Licence of the weights: Apache-2.0 (model card)
- Training data: ImageNet-1k (model card). ImageNet has its own terms for the images, which are assumed to limit them to non-commercial research (unconfirmed)
- Changes: exported to ONNX, large weights stored as int8 (`mobilenetv4-int8.onnx`)

## TinyCLIP ViT-8M/16 (scene classification)

- Source: <https://huggingface.co/wkcn/TinyCLIP-ViT-8M-16-Text-3M-YFCC15M/tree/a2a8c6eaa2549ad66eb7c31b85022bf58273a26c>, files `model.safetensors` and `tokenizer.json`
- Licence of the weights: MIT (model card)
- Training data: YFCC-15M (model card). The photos carry individual Creative Commons licences, some of them non-commercial (unconfirmed)
- Changes: image encoder exported to ONNX with large weights stored as int8 (`tinyclip-vision-int8.onnx`); the text encoder only produces the prompt embeddings (`scene-text.bin`, `scene-classes.tsv`) and is not shipped

## Not covered here

Licences of Rust crates and of the Python packages (used only on the development machine, never shipped) are not part of this file. The sample photos and their licences are listed in `sample-images.tsv`.
