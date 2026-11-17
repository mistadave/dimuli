# Phase 9: Filters and Adjustments - Discussion Log

> **Audit trail only.** Do not use as input to planning, research, or execution agents.
> Decisions are captured in CONTEXT.md — this log preserves the alternatives considered.

**Date:** 2026-11-17
**Phase:** 09-filters-and-adjustments
**Areas discussed:** Scope of application, Presets, Sliders and UI placement, Live behaviour

---

## Scope of application

| Option | Description | Selected |
|--------|-------------|----------|
| Whole collage | One setting for all images, no cell selection | ✓ |
| Per image | Own filters per image, needs cell selection | |
| Both | Global + per-image fine-tuning | |

| Option | Description | Selected |
|--------|-------------|----------|
| Images only | Background colour stays exact | ✓ |
| Whole canvas | Filter over the finished collage incl. background | |

| Option | Description | Selected |
|--------|-------------|----------|
| Filter persists | Like `Style`, across template/count changes | ✓ |
| Reset on new image pick | | |

## Presets

| Option | Description | Selected |
|--------|-------------|----------|
| ~8 classic | Original, Lebendig, Warm, Kühl, Vintage, S/W, Sepia, Dramatisch | ✓ |
| ~4 | Minimal set | |
| 12+ | Instagram-like range | |

| Option | Description | Selected |
|--------|-------------|----------|
| Mini preview thumbnails | Strip like the template bar | ✓ |
| Names only | Chips/buttons | |

| Option | Description | Selected |
|--------|-------------|----------|
| Intensity slider 0–100 % | | ✓ |
| No intensity | | |

## Sliders and UI placement

| Option | Description | Selected |
|--------|-------------|----------|
| Basic (brightness, contrast, saturation) | | ✓ |
| Colour (warmth, tint) | | ✓ |
| Look (fade) | | ✓ |
| Extras (vignette, sharpness/clarity, highlights/shadows) | | partial |

**User's choice:** Basic, Colour, Look, plus sharpness/clarity and highlights/shadows. Vignette as an optional feature for a later milestone.

| Option | Description | Selected |
|--------|-------------|----------|
| Own panel with "Stil \| Filter" toggle | | ✓ |
| Inside existing style panel | | |
| Separate full-screen | | |

| Option | Description | Selected |
|--------|-------------|----------|
| Preset "Original" + double tap per slider | | ✓ |
| Single reset button | | |

## Live behaviour

| Option | Description | Selected |
|--------|-------------|----------|
| Live, throttled | Background compute, newest result wins | ✓ |
| On release only | | |
| Coarse live, fine on release | | |

| Option | Description | Selected |
|--------|-------------|----------|
| Sliders add on top of preset | | |
| Preset sets the sliders | Then "Benutzerdefiniert" | ✓ |

| Option | Description | Selected |
|--------|-------------|----------|
| Intensity scales sliders, disabled after manual change | | ✓ |
| Intensity always blends original ↔ current state | | |

| Option | Description | Selected |
|--------|-------------|----------|
| Before/after by press-and-hold | | ✓ |
| No comparison | | |

| Option | Description | Selected |
|--------|-------------|----------|
| Session only | | ✓ |
| Default preset in settings | | |

## Claude's Discretion

- Preset values, slider ranges, pixel math, live-job cancellation, preview buffer memory strategy, compare button design.

## Deferred Ideas

- Vignette (later milestone), per-image filters, default preset in settings.
