#!/usr/bin/env python3
"""Deterministic panel lettering for Comic Sol."""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import math
import re
import sys
import tempfile
import unicodedata
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path
from typing import Never, cast

if __package__ in {None, ""}:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    __package__ = "comic_sol_product.engine"

from PIL import Image, ImageDraw, ImageFilter, ImageFont, ImageOps

from .comic_sol import atomic_write_bytes, canonical_artifact_bytes, read_json
from .core_primitives import (
    _tail_intersects_ellipse,
    _tail_intersects_tail,
    _tail_polygon,
    dialogue_attribution_conflicts,
    rectangles_overlap,
    subject_keepout_radius,
)
from .input_limits import MAX_JSON_BYTES, loads_bounded_json
from .project_io import (
    PROJECT_OPERATION_LOCK_TIMEOUT,
    ProjectLock,
    ProjectTransaction,
    contained_project_path,
    open_path_nofollow,
    read_contained_bytes,
)
from .schema import read_project_manifest
from .raster_limits import MAX_DECODED_PIXELS
from .sfx_verification import (
    is_deterministic_sfx,
    render_mode_problem,
    sfx_provenance,
)
from .typography import (
    LETTERING_GEOMETRY_SCHEMA_VERSION,
    SCRIPT_EXTENSION_KEY,
    display_content,
    lettering_geometry_hash,
    normalize_content,
    preflight_text_items,
)
from .font_cmap import font_supports
from .font_coverage import is_combining, script_for_codepoint


ROOT = Path(__file__).resolve().parents[1]
DEFAULT_FONT_PATH = ROOT / "assets/fonts/ComicNeue-Regular.ttf"
FONT_PATH = DEFAULT_FONT_PATH
FONT_PATH_BOLD = ROOT / "assets/fonts/ComicNeue-Bold.ttf"
FONT_PATH_FALLBACK = ROOT / "assets/fonts/NotoSans-Regular.ttf"
# Optional per-script faces, keyed by the script names `font_coverage` declares.
# Empty by default: the bundled policy is three faces, and an author opts into a
# script extension per run so no install carries fonts it will never letter with.
SCRIPT_FONT_EXTENSIONS: dict[str, Path] = {}
ANCHORS = (
    "top-left",
    "top-center",
    "top-right",
    "middle-right",
    "bottom-right",
    "bottom-center",
    "bottom-left",
    "middle-left",
)
# A w x h text block only fits inside an ellipse whose axes are at least
# sqrt(2) times w and h, so balloons budget and circumscribe text with it.
ELLIPSE_TEXT_RATIO = math.sqrt(2.0)
BALLOON_PADDING = 19
CAPTION_PADDING = 20
# Lettered SFX carries no balloon or strip, so its padding only keeps the outlined
# glyphs off the edge of the rectangle they were fitted into.
SFX_PADDING = 10
# SFX is display typography, not body text, so it is sized from a much larger
# range than dialogue.
#
# The floor is one step above the largest dialogue size on purpose. An effect that
# had been allowed to shrink to dialogue scale would still be drawn, still be
# recorded as lettered SFX, and still read as a caption nobody put a box around —
# a silent quality failure. Refusing to place it instead surfaces the real problem
# (the effect is too long for the panel it was anchored to) as
# `does not fit inside the panel`, which the author can act on.
SFX_MINIMUM_FONT_SIZE = 44
SFX_FONT_SIZES = range(120, SFX_MINIMUM_FONT_SIZE - 1, -4)
# Ink weight for the keyline drawn around SFX glyphs. Effects are drawn straight
# onto artwork with no shape behind them, so the outline is what keeps them
# readable over both a bright sky and a dark interior.
SFX_STROKE_RATIO = 0.11
SFX_STROKE_MINIMUM = 3
SFX_FILL = (255, 255, 255, 255)
SFX_STROKE_FILL = (15, 15, 15, 255)
# Panels are page-sized at most (1600x2400); sixteen page areas leaves room for
# oversampled source art while rejecting decompression bombs.
BALLOON_SUPERSAMPLE = 6


def normalized_word_count(text: str) -> int:
    """Count whitespace-separated words after deterministic normalization."""
    return len(normalize_content(text).split())


def _parse_emphasis(text: str) -> list[tuple[str, bool]]:
    """Parse complete ``**bold**`` spans into text and emphasis chunks."""
    parts = text.split("**")
    if len(parts) % 2 == 0 or any(not parts[index].strip() for index in range(1, len(parts), 2)):
        return [(text, False)]
    return [(part, index % 2 != 0) for index, part in enumerate(parts) if part]


def _font_supports(path: Path, character: str) -> bool:
    """Return whether a font's Unicode cmap maps one character to a glyph."""
    return font_supports(path, character)


@lru_cache(maxsize=None)
def _load_font_path(path: str, size: int) -> ImageFont.FreeTypeFont:
    return ImageFont.truetype(path, size)


def _load_font(size: int, bold: bool = False) -> ImageFont.FreeTypeFont:
    """Load a dialogue face, falling back when the requested face is unavailable."""
    path = FONT_PATH_BOLD if bold else FONT_PATH
    try:
        return _load_font_path(str(path), size)
    except OSError:
        return _load_font_path(str(FONT_PATH_FALLBACK), size)


def _font_path(font: ImageFont.FreeTypeFont) -> Path:
    return Path(cast(str, font.path))


def _font_size(font: ImageFont.FreeTypeFont) -> int:
    return cast(int, font.size)


def _script_extension_font(size: int, character: str) -> ImageFont.FreeTypeFont | None:
    """Load the configured face for a character's script when it covers it."""
    if not SCRIPT_FONT_EXTENSIONS:
        return None
    path = SCRIPT_FONT_EXTENSIONS.get(script_for_codepoint(ord(character)))
    if path is None or not _font_supports(Path(path), character):
        return None
    try:
        return _load_font_path(str(path), size)
    except OSError:
        return None


def _font_tokens(
    text: str,
    size: int,
    bold: bool = False,
    primary: ImageFont.FreeTypeFont | None = None,
    base_font: ImageFont.FreeTypeFont | None = None,
) -> tuple[list[tuple[str, ImageFont.FreeTypeFont]], ImageFont.FreeTypeFont | None]:
    primary = primary or _load_font(size, bold)
    fallback = _load_font_path(str(FONT_PATH_FALLBACK), size)
    primary_path = _font_path(primary)
    fallback_path = _font_path(fallback)
    tokens: list[tuple[str, ImageFont.FreeTypeFont]] = []
    for character in text:
        combining = is_combining(ord(character))
        if character == "\n":
            selected = primary
        elif (
            combining and base_font is not None and _font_supports(_font_path(base_font), character)
        ):
            selected = base_font
        elif _font_supports(primary_path, character):
            selected = primary
        elif _font_supports(fallback_path, character):
            selected = fallback
        else:
            selected = _script_extension_font(size, character) or fallback
        tokens.append((character, selected))
        if character == "\n" or character.isspace():
            base_font = None
        elif not combining:
            base_font = selected
    return tokens, base_font


def _font_runs(
    text: str,
    size: int,
    bold: bool = False,
    primary: ImageFont.FreeTypeFont | None = None,
) -> tuple[tuple[str, ImageFont.FreeTypeFont], ...]:
    """Group text into adjacent runs using preflight-compatible font selection.

    Combining marks prefer their base face; other glyphs try the styled face,
    Unicode fallback, then script extension. Uncovered glyphs remain visible as
    the fallback face's `.notdef` box.
    """
    tokens, _ = _font_tokens(text, size, bold, primary)
    return _merge_font_tokens(tokens)


def _styled_font_runs(
    text: str,
    regular_font: ImageFont.FreeTypeFont,
) -> tuple[tuple[str, ImageFont.FreeTypeFont], ...]:
    """Compose emphasis chunks and per-character fallback into drawable runs."""
    runs: list[tuple[str, ImageFont.FreeTypeFont]] = []
    base_font = None
    for chunk, bold in _parse_emphasis(text):
        size = _font_size(regular_font)
        primary = _load_font(size, True) if bold else regular_font
        tokens, base_font = _font_tokens(chunk, size, bold, primary, base_font)
        for run_text, run_font in _merge_font_tokens(tokens):
            if runs and _font_path(runs[-1][1]) == _font_path(run_font):
                runs[-1] = (runs[-1][0] + run_text, run_font)
            else:
                runs.append((run_text, run_font))
    return tuple(runs)


@dataclass(frozen=True)
class _StyledLine:
    runs: tuple[tuple[str, ImageFont.FreeTypeFont], ...]
    width: float
    top: int
    bottom: int

    @property
    def height(self) -> int:
        return self.bottom - self.top


@dataclass(frozen=True)
class _StyledLayout:
    lines: tuple[_StyledLine, ...]
    spacing: int

    @property
    def width(self) -> float:
        return max((line.width for line in self.lines), default=0.0)

    @property
    def height(self) -> int:
        return sum(line.height for line in self.lines) + self.spacing * max(0, len(self.lines) - 1)


def _merge_font_tokens(
    tokens: list[tuple[str, ImageFont.FreeTypeFont]],
) -> tuple[tuple[str, ImageFont.FreeTypeFont], ...]:
    """Merge adjacent character tokens that use the same font face."""
    runs: list[tuple[str, ImageFont.FreeTypeFont]] = []
    for character, font in tokens:
        if runs and _font_path(runs[-1][1]) == _font_path(font):
            runs[-1] = (runs[-1][0] + character, font)
        else:
            runs.append((character, font))
    return tuple(runs)


def _measure_styled_line(
    draw: ImageDraw.ImageDraw,
    tokens: list[tuple[str, ImageFont.FreeTypeFont]],
    regular_font: ImageFont.FreeTypeFont,
) -> _StyledLine:
    """Measure one mixed-font line from the baseline used to draw it."""
    runs = _merge_font_tokens(tokens)
    width = sum(draw.textlength(text, font=run_font) for text, run_font in runs)
    if runs:
        boxes = [draw.textbbox((0, 0), text, font=run_font, anchor="ls") for text, run_font in runs]
    else:
        boxes = [draw.textbbox((0, 0), "Ag", font=regular_font, anchor="ls")]
    return _StyledLine(
        runs=runs,
        width=width,
        top=cast(int, min(box[1] for box in boxes)),
        bottom=cast(int, max(box[3] for box in boxes)),
    )


def _is_grapheme_extend(character: str) -> bool:
    codepoint = ord(character)
    return (
        unicodedata.category(character).startswith("M")
        or character in {"\u200c", "\ufe0e", "\ufe0f"}
        or 0x1F3FB <= codepoint <= 0x1F3FF
        or 0xE0020 <= codepoint <= 0xE007F
    )


def _is_regional_indicator(character: str) -> bool:
    return 0x1F1E6 <= ord(character) <= 0x1F1FF


def _is_grapheme_prepend(character: str) -> bool:
    codepoint = ord(character)
    return any(
        start <= codepoint <= end
        for start, end in (
            (0x0600, 0x0605),
            (0x06DD, 0x06DD),
            (0x070F, 0x070F),
            (0x0890, 0x0891),
            (0x08E2, 0x08E2),
            (0x0D4E, 0x0D4E),
            (0x110BD, 0x110BD),
            (0x110CD, 0x110CD),
            (0x111C2, 0x111C3),
            (0x1193F, 0x1193F),
            (0x11941, 0x11941),
            (0x11A3A, 0x11A3A),
            (0x11A84, 0x11A89),
            (0x11D46, 0x11D46),
            (0x11F02, 0x11F02),
        )
    )


def _hangul_break_type(character: str) -> str | None:
    codepoint = ord(character)
    if 0x1100 <= codepoint <= 0x115F or 0xA960 <= codepoint <= 0xA97C:
        return "L"
    if 0x1160 <= codepoint <= 0x11A7 or 0xD7B0 <= codepoint <= 0xD7C6:
        return "V"
    if 0x11A8 <= codepoint <= 0x11FF or 0xD7CB <= codepoint <= 0xD7FB:
        return "T"
    if 0xAC00 <= codepoint <= 0xD7A3:
        return "LV" if (codepoint - 0xAC00) % 28 == 0 else "LVT"
    return None


def _hangul_graphemes_join(previous: str, current: str) -> bool:
    previous_type = _hangul_break_type(previous)
    current_type = _hangul_break_type(current)
    return (
        (previous_type == "L" and current_type in {"L", "V", "LV", "LVT"})
        or (previous_type in {"LV", "V"} and current_type in {"V", "T"})
        or (previous_type in {"LVT", "T"} and current_type == "T")
    )


def _ends_with_grapheme_linker(
    cluster: list[tuple[str, ImageFont.FreeTypeFont]],
) -> bool:
    for character, _ in reversed(cluster):
        if character == "\u200d":
            continue
        if _is_grapheme_extend(character):
            if unicodedata.combining(character) == 9:
                return True
            continue
        return False
    return False


def _grapheme_token_clusters(
    tokens: list[tuple[str, ImageFont.FreeTypeFont]],
) -> list[list[tuple[str, ImageFont.FreeTypeFont]]]:
    """Keep common combining, emoji, flag, and decomposed Hangul sequences intact."""
    clusters: list[list[tuple[str, ImageFont.FreeTypeFont]]] = []
    current: list[tuple[str, ImageFont.FreeTypeFont]] = []
    regional_indicators = 0
    join_next = False
    prepend_pending = False

    for token in tokens:
        character = token[0]
        if not current:
            current = [token]
            regional_indicators = 1 if _is_regional_indicator(character) else 0
            join_next = character == "\u200d"
            prepend_pending = _is_grapheme_prepend(character)
            continue

        previous_base = next(
            (
                prior
                for prior, _ in reversed(current)
                if not _is_grapheme_extend(prior) and prior != "\u200d"
            ),
            "",
        )
        joins_cluster = (
            _is_grapheme_extend(character)
            or character == "\u200d"
            or join_next
            or prepend_pending
            or _hangul_graphemes_join(previous_base, character)
            or (_is_regional_indicator(character) and regional_indicators % 2 == 1)
            or (
                _ends_with_grapheme_linker(current)
                and unicodedata.category(character).startswith("L")
            )
        )
        if joins_cluster:
            current.append(token)
        else:
            clusters.append(current)
            current = [token]
            regional_indicators = 0

        if _is_regional_indicator(character):
            regional_indicators += 1
        elif not _is_grapheme_extend(character) and character != "\u200d":
            regional_indicators = 0
        join_next = character == "\u200d"
        if not _is_grapheme_extend(character):
            prepend_pending = _is_grapheme_prepend(character)

    if current:
        clusters.append(current)
    return clusters


_CJK_NO_LINE_START = frozenset(
    "、。，．！？：；｡､）］｝〉》」』】〕〗〙〛"
    ".,!?:;…‥・ー々ゝゞヽヾ"
    "ぁぃぅぇぉっゃゅょゎゕゖァィゥェォッャュョヮヵヶㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿ"
)
_CJK_NO_LINE_END = frozenset("（［｛〈《「『【〔〖〘〚")


def _cluster_base_character(cluster: list[tuple[str, ImageFont.FreeTypeFont]]) -> str:
    return next(
        (
            character
            for character, _ in cluster
            if not _is_grapheme_extend(character) and character != "\u200d"
        ),
        cluster[0][0] if cluster else "",
    )


def _is_cjk_line_break_character(character: str) -> bool:
    codepoint = ord(character)
    if 0x3000 <= codepoint <= 0x303F:
        return True
    name = unicodedata.name(character, "")
    return name.startswith(
        (
            "CJK UNIFIED IDEOGRAPH-",
            "CJK COMPATIBILITY IDEOGRAPH-",
            "HIRAGANA LETTER ",
            "HIRAGANA DIGRAPH ",
            "KATAKANA LETTER ",
            "KATAKANA DIGRAPH ",
            "KATAKANA-HIRAGANA ",
            "HANGUL SYLLABLE ",
            "HANGUL LETTER ",
            "BOPOMOFO LETTER ",
        )
    )


def _cjk_break_allowed(
    previous: list[tuple[str, ImageFont.FreeTypeFont]],
    current: list[tuple[str, ImageFont.FreeTypeFont]],
) -> bool:
    """Allow ideographic/kana boundaries without stranding opening or closing punctuation."""
    previous_character = _cluster_base_character(previous)
    current_character = _cluster_base_character(current)
    if not previous_character or not current_character:
        return False
    if (
        current_character in _CJK_NO_LINE_START
        or unicodedata.category(current_character) in {"Pe", "Pf"}
        or previous_character in _CJK_NO_LINE_END
        or unicodedata.category(previous_character) in {"Ps", "Pi"}
    ):
        return False
    return _is_cjk_line_break_character(previous_character) or _is_cjk_line_break_character(
        current_character
    )


def _cjk_word_units(
    clusters: list[list[tuple[str, ImageFont.FreeTypeFont]]],
) -> list[list[tuple[str, ImageFont.FreeTypeFont]]]:
    if not clusters:
        return []
    units: list[list[tuple[str, ImageFont.FreeTypeFont]]] = [list(clusters[0])]
    for previous, current in zip(clusters, clusters[1:], strict=False):
        if _cjk_break_allowed(previous, current):
            units.append(list(current))
        else:
            units[-1].extend(current)
    return units


def _split_oversized_word_unit(
    draw: ImageDraw.ImageDraw,
    unit: list[tuple[str, ImageFont.FreeTypeFont]],
    regular_font: ImageFont.FreeTypeFont,
    maximum_width: float,
) -> list[list[tuple[str, ImageFont.FreeTypeFont]]] | None:
    clusters = _grapheme_token_clusters(unit)
    if any(_is_cjk_line_break_character(_cluster_base_character(cluster)) for cluster in clusters):
        return None

    pieces: list[list[tuple[str, ImageFont.FreeTypeFont]]] = []
    current: list[tuple[str, ImageFont.FreeTypeFont]] = []
    for cluster in clusters:
        candidate = current + cluster
        if current and _measure_styled_line(draw, candidate, regular_font).width > maximum_width:
            pieces.append(current)
            current = list(cluster)
        else:
            current = candidate
        if _measure_styled_line(draw, current, regular_font).width > maximum_width:
            return None
    if current:
        pieces.append(current)
    return pieces


def _word_break_units(
    draw: ImageDraw.ImageDraw,
    word: list[tuple[str, ImageFont.FreeTypeFont]],
    regular_font: ImageFont.FreeTypeFont,
    maximum_width: float,
) -> list[list[tuple[str, ImageFont.FreeTypeFont]]] | None:
    clusters = _grapheme_token_clusters(word)
    split_units: list[list[tuple[str, ImageFont.FreeTypeFont]]] = []
    for unit in _cjk_word_units(clusters):
        if _measure_styled_line(draw, unit, regular_font).width <= maximum_width:
            split_units.append(unit)
            continue
        pieces = _split_oversized_word_unit(draw, unit, regular_font, maximum_width)
        if pieces is None:
            return None
        split_units.extend(pieces)
    return split_units


def _layout_styled_text(
    draw: ImageDraw.ImageDraw,
    content: str,
    regular_font: ImageFont.FreeTypeFont,
    maximum_width: float,
    spacing: int = 6,
    emphasis: bool = True,
) -> _StyledLayout | None:
    """Wrap parsed dialogue runs using the exact fonts that will draw them."""
    if maximum_width <= 0:
        return None

    paragraphs: list[list[tuple[str, ImageFont.FreeTypeFont]]] = [[]]
    source_runs = (
        _styled_font_runs(content, regular_font)
        if emphasis
        else _font_runs(content, _font_size(regular_font), primary=regular_font)
    )
    for text, run_font in source_runs:
        for character in text:
            if character == "\n":
                paragraphs.append([])
            else:
                paragraphs[-1].append((character, run_font))

    lines: list[_StyledLine] = []
    for paragraph in paragraphs:
        words: list[
            tuple[
                list[tuple[str, ImageFont.FreeTypeFont]],
                list[tuple[str, ImageFont.FreeTypeFont]],
            ]
        ] = []
        separator: list[tuple[str, ImageFont.FreeTypeFont]] = []
        word: list[tuple[str, ImageFont.FreeTypeFont]] = []
        for token in paragraph:
            if token[0].isspace():
                if word:
                    words.append((separator, word))
                    separator = []
                    word = []
                separator.append(token)
            else:
                word.append(token)
        if word:
            words.append((separator, word))

        if not words:
            lines.append(_measure_styled_line(draw, [], regular_font))
            continue

        current: list[tuple[str, ImageFont.FreeTypeFont]] = []
        for between, next_word in words:
            units = _word_break_units(draw, next_word, regular_font, maximum_width)
            if units is None:
                return None
            for index, unit in enumerate(units):
                separator_tokens = between if index == 0 else []
                candidate = current + separator_tokens + unit
                candidate_line = _measure_styled_line(draw, candidate, regular_font)
                if candidate_line.width <= maximum_width:
                    current = candidate
                    continue
                if not current:
                    return None
                lines.append(_measure_styled_line(draw, current, regular_font))
                current = list(unit)
                if _measure_styled_line(draw, current, regular_font).width > maximum_width:
                    return None
        if current:
            lines.append(_measure_styled_line(draw, current, regular_font))

    return _StyledLayout(tuple(lines), spacing)


def _draw_font_runs(
    draw: ImageDraw.ImageDraw,
    runs: tuple[tuple[str, ImageFont.FreeTypeFont], ...],
    position: tuple[float, float],
    fill: tuple[int, ...],
    *,
    stroke_width: int = 1,
    stroke_fill: tuple[int, ...] | None = None,
) -> None:
    """Draw one line of mixed-font runs from a shared baseline.

    The keyline defaults to one pixel of the fill colour, which is what gives
    Comic Neue the confident ink weight used by print-comic dialogue without
    changing measured glyph advances. A caller may widen it and colour it
    separately — lettered SFX does, because it is drawn straight onto artwork with
    no balloon or strip behind it — and because Pillow strokes outward from the
    same advances, the measured layout stays exact either way.
    """
    x, y = position
    for text, run_font in runs:
        draw.text(
            (x, y),
            text,
            font=run_font,
            fill=fill,
            anchor="ls",
            stroke_width=stroke_width,
            stroke_fill=fill if stroke_fill is None else stroke_fill,
        )
        x += draw.textlength(text, font=run_font)


def _draw_styled_layout(
    draw: ImageDraw.ImageDraw,
    layout: _StyledLayout,
    center_x: float,
    top_y: float,
    fill: tuple[int, ...],
    *,
    stroke_width: int = 1,
    stroke_fill: tuple[int, ...] | None = None,
) -> None:
    """Draw a measured layout with every line centered independently."""
    line_top = top_y
    for line in layout.lines:
        _draw_font_runs(
            draw,
            line.runs,
            (center_x - line.width / 2, line_top - line.top),
            fill,
            stroke_width=stroke_width,
            stroke_fill=stroke_fill,
        )
        line_top += line.height + layout.spacing


def _sfx_stroke_width(font: ImageFont.FreeTypeFont) -> int:
    """Return the keyline width that keeps SFX legible at its drawn size."""
    return max(SFX_STROKE_MINIMUM, round(font.size * SFX_STROKE_RATIO))


def _resolve_speaker(character_bible: list[dict], speaker: object) -> tuple[str, str]:
    """Resolve one authored speaker token to a stable character-bible identity.

    Returns the canonical character ID and how it was established: `declared`
    when the token is a bible ID, `inferred` when it is a display name that
    resolves to exactly one character. A display name shared by two characters
    names no one in particular, so it is refused rather than resolved by
    authoring order.
    """
    if not isinstance(speaker, str) or not speaker:
        raise ValueError(f"unknown dialogue character: {speaker}")
    identified = [
        character.get("id")
        for character in character_bible
        if isinstance(character, dict)
        and isinstance(character.get("id"), str)
        and character.get("id")
    ]
    if speaker in identified:
        return speaker, "declared"
    named = sorted(
        {
            character["id"]
            for character in character_bible
            if isinstance(character, dict)
            and character.get("name") == speaker
            and isinstance(character.get("id"), str)
            and character.get("id")
        }
    )
    if len(named) > 1:
        raise ValueError(
            "dialogue-attribution-ambiguous: display name "
            f"{speaker!r} resolves to characters {', '.join(named)}"
        )
    if not named:
        raise ValueError(f"unknown dialogue character: {speaker}")
    return named[0], "inferred"


def _panel_attributions(
    ordered: list[dict], character_bible: list[dict]
) -> dict[str, dict[str, object]]:
    """Bind every spoken balloon in one panel to a verifiable speaker identity.

    Each dialogue item is resolved to a stable character ID and to the anchor it
    speaks from, then the panel is checked as a whole: attribution that two
    balloons could equally claim is refused here rather than drawn and left for a
    reader to guess.
    """
    attributions: dict[str, dict[str, object]] = {}
    for item in ordered:
        if item.get("kind") != "dialogue":
            continue
        speaker, resolution = _resolve_speaker(character_bible, item.get("speaker"))
        key = item.get("id")
        if not isinstance(key, str) or not key:
            # Placements, page-QA regions, and reviewer evidence all address a
            # balloon by text ID, so a balloon without one cannot carry
            # attribution anything downstream is able to verify.
            raise ValueError("dialogue-attribution-required: every spoken balloon needs a text ID")
        if key in attributions:
            # Placements and page-QA regions are both keyed by text ID, so a
            # duplicate ID leaves one of the two balloons attributed to the
            # other's speaker with nothing in the record to reveal it.
            raise ValueError(
                f"dialogue-attribution-ambiguous: text ID {key} is used by two spoken balloons"
            )
        attributions[key] = {
            "authored_speaker": item.get("speaker"),
            "resolution": resolution,
            "speaker": speaker,
            "speaker_anchor": item.get("speaker_anchor"),
        }
    conflicts = dialogue_attribution_conflicts(
        [
            (item_id, str(record["speaker"]), record["speaker_anchor"])
            for item_id, record in attributions.items()
        ]
    )
    if conflicts:
        detail = "; ".join(
            f"{reason} between {first} and {second}" for reason, first, second in conflicts
        )
        raise ValueError(f"dialogue-attribution-ambiguous: {detail}")
    return attributions


def _anchor_rect(anchor: str, width: int, height: int) -> dict[str, int]:
    inset_x = max(4, round(width * 0.04))
    inset_y = max(4, round(height * 0.04))
    box_width = min(width - 2 * inset_x, max(1, round(width * 0.42)))
    box_height = min(height - 2 * inset_y, max(1, round(height * 0.30)))
    horizontal = {
        "left": inset_x,
        "center": (width - box_width) // 2,
        "right": width - inset_x - box_width,
    }
    vertical = {
        "top": inset_y,
        "middle": (height - box_height) // 2,
        "bottom": height - inset_y - box_height,
    }
    vertical_name, horizontal_name = anchor.split("-", 1)
    return {
        "x": horizontal[horizontal_name],
        "y": vertical[vertical_name],
        "width": box_width,
        "height": box_height,
    }


_overlap = rectangles_overlap


def _text_padding(kind: object) -> int:
    """Return the padding between a text block and the shape drawn around it."""
    if kind == "dialogue":
        return BALLOON_PADDING
    if kind == "sfx":
        return SFX_PADDING
    return CAPTION_PADDING


def _sfx_text_width(box_width: float, font: ImageFont.FreeTypeFont) -> float:
    """Return the wrapping width lettered SFX may use inside its rectangle.

    The keyline grows outward from the glyph advances Pillow measured, so the
    stroke is reserved here rather than discovered after the text has already been
    fitted. Without it, a heavily outlined effect would spill past the rectangle
    that placement reserved and could touch a balloon that placement considered
    clear.
    """
    return _text_wrap_width("sfx", box_width - 2 * _sfx_stroke_width(font))


def _text_wrap_width(kind: object, box_width: float) -> float:
    """Return the wrapping width a text block may use inside its drawn shape."""
    inner = max(1.0, box_width - 2 * _text_padding(kind))
    # Balloon text is inscribed in the ellipse rather than in the box bounding
    # it, so only inner / sqrt(2) of that box is usable text width.
    return inner / ELLIPSE_TEXT_RATIO if kind == "dialogue" else inner


def _balloon_box(layout: _StyledLayout) -> tuple[int, int]:
    """Return the ellipse box that circumscribes one centered text block."""
    return (
        math.ceil(layout.width * ELLIPSE_TEXT_RATIO) + 2 * BALLOON_PADDING,
        math.ceil(layout.height * ELLIPSE_TEXT_RATIO) + 2 * BALLOON_PADDING,
    )


def _fitted_item_rect(
    draw: ImageDraw.ImageDraw,
    item: dict,
    maximum: dict[str, int],
    font: ImageFont.FreeTypeFont,
) -> dict[str, int]:
    """Fit a rendered text shape inside its anchor's maximum placement area."""
    kind = item.get("kind")
    if kind not in {"caption", "dialogue", "sfx"}:
        return dict(maximum)
    is_sfx_item = kind == "sfx"
    layout = _layout_styled_text(
        draw,
        display_content(kind, item.get("content", "")),
        font,
        _sfx_text_width(maximum["width"], font)
        if is_sfx_item
        else _text_wrap_width(kind, maximum["width"]),
        emphasis=kind == "dialogue",
    )
    if layout is None:
        raise ValueError(f"text item {item.get('id', 'unknown')} cannot be wrapped")
    if kind == "dialogue":
        box_width, box_height = _balloon_box(layout)
    elif is_sfx_item:
        # SFX draws no shape, so its rectangle is the outlined text plus padding.
        # It is reserved in `occupied` exactly like a balloon: an effect the engine
        # drew must not be printed over dialogue the engine also drew.
        inset = SFX_PADDING + _sfx_stroke_width(font)
        box_width = math.ceil(layout.width) + 2 * inset
        box_height = layout.height + 2 * inset
    else:
        box_width = math.ceil(layout.width) + 2 * CAPTION_PADDING
        box_height = layout.height + CAPTION_PADDING
    fitted_width = min(maximum["width"], box_width)
    fitted_height = min(maximum["height"], box_height)

    anchor = item.get("anchor", "top-left")
    vertical, horizontal = anchor.split("-", 1) if anchor in ANCHORS else ("top", "left")
    x = {
        "left": maximum["x"],
        "center": maximum["x"] + (maximum["width"] - fitted_width) // 2,
        "right": maximum["x"] + maximum["width"] - fitted_width,
    }[horizontal]
    y = {
        "top": maximum["y"],
        "middle": maximum["y"] + (maximum["height"] - fitted_height) // 2,
        "bottom": maximum["y"] + maximum["height"] - fitted_height,
    }[vertical]
    return {"x": x, "y": y, "width": fitted_width, "height": fitted_height}


def _organic_tail_geometry(
    rect: dict[str, int],
    speaker_anchor: list[float],
    image_width: int,
    image_height: int,
    voice_source: str,
) -> dict[str, object]:
    """Resolve one compact, tapered cubic tail toward an explicit voice source."""
    if voice_source not in {"human", "device"}:
        raise ValueError("dialogue voice source must be human or device")
    if (
        not isinstance(speaker_anchor, list)
        or len(speaker_anchor) != 2
        or any(
            isinstance(value, bool)
            or not isinstance(value, (int, float))
            or not math.isfinite(float(value))
            or not 0 <= value <= 1
            for value in speaker_anchor
        )
    ):
        raise ValueError("speaker anchor must contain finite normalized coordinates")
    target_x = round(float(speaker_anchor[0]) * image_width)
    target_y = round(float(speaker_anchor[1]) * image_height)
    center_x = rect["x"] + rect["width"] / 2
    center_y = rect["y"] + rect["height"] / 2
    radius_x = max(0.5, rect["width"] / 2)
    radius_y = max(0.5, rect["height"] / 2)
    delta_x = target_x - center_x
    delta_y = target_y - center_y
    normalized_distance = math.sqrt((delta_x / radius_x) ** 2 + (delta_y / radius_y) ** 2)
    if normalized_distance <= 1.08:
        raise ValueError("speaker anchor must remain outside the balloon outline")
    scale = 1 / normalized_distance
    attachment_x = center_x + delta_x * scale
    attachment_y = center_y + delta_y * scale
    source_distance = math.hypot(target_x - attachment_x, target_y - attachment_y)
    # The gap reserved here is the same clearance page QA requires between a
    # balloon and a protected subject anchor, so this balloon can never fail the
    # balloon-subject-obstruction audit against the anchor it speaks from. Other
    # lines' anchors are not considered during placement and are audited there.
    minimum_source_gap = subject_keepout_radius(image_width, image_height)
    available_length = source_distance - minimum_source_gap
    maximum_length = min(
        min(radius_x, radius_y) * 0.9,
        min(image_width, image_height) * 0.12,
    )
    if available_length < 12.0:
        raise ValueError("speaker anchor is too close to the balloon for a readable tail")
    tail_length = min(available_length, maximum_length)
    source_gap = source_distance - tail_length
    unit_x = (target_x - attachment_x) / source_distance
    unit_y = (target_y - attachment_y) / source_distance
    half_base = max(5.0, min(14.0, tail_length * 0.18))

    # Begin both cubic sides inside the balloon body. The merged mask then
    # computes the visible ellipse/tail intersection naturally, avoiding the
    # cusp and shoulder produced by forcing roots onto the ellipse outline.
    normal_x, normal_y = -unit_y, unit_x
    root_depth = min(10.0, half_base * 0.7)
    base_one = (
        attachment_x - unit_x * root_depth + normal_x * half_base,
        attachment_y - unit_y * root_depth + normal_y * half_base,
    )
    base_two = (
        attachment_x - unit_x * root_depth - normal_x * half_base,
        attachment_y - unit_y * root_depth - normal_y * half_base,
    )
    tip = (
        attachment_x + unit_x * tail_length,
        attachment_y + unit_y * tail_length,
    )
    shoulder_run = min(22.0, tail_length * 0.30)
    near_tip_run = min(24.0, tail_length * 0.30)
    near_tip_half_width = max(2.6, half_base * 0.30)
    first_controls = (
        (
            attachment_x + unit_x * shoulder_run + normal_x * half_base * 0.92,
            attachment_y + unit_y * shoulder_run + normal_y * half_base * 0.92,
        ),
        (
            tip[0] - unit_x * near_tip_run + normal_x * near_tip_half_width,
            tip[1] - unit_y * near_tip_run + normal_y * near_tip_half_width,
        ),
    )
    second_controls = (
        (
            attachment_x + unit_x * shoulder_run - normal_x * half_base * 0.92,
            attachment_y + unit_y * shoulder_run - normal_y * half_base * 0.92,
        ),
        (
            tip[0] - unit_x * near_tip_run - normal_x * near_tip_half_width,
            tip[1] - unit_y * near_tip_run - normal_y * near_tip_half_width,
        ),
    )

    def rounded(point: tuple[float, float]) -> list[float]:
        return [round(point[0], 4), round(point[1], 4)]

    return {
        "attachment": rounded((attachment_x, attachment_y)),
        "base": [rounded(base_one), rounded(base_two)],
        "control": [
            [rounded(point) for point in first_controls],
            [rounded(point) for point in second_controls],
        ],
        "length": round(tail_length, 4),
        "policy_version": "organic-cubic-v1",
        "source_gap": round(source_gap, 4),
        "speaker_anchor": [float(value) for value in speaker_anchor],
        "tip": rounded(tip),
        "voice_source": voice_source,
        "width": round(half_base * 2, 4),
    }


def _expand_balloon_outline(mask: Image.Image) -> Image.Image:
    # Twelve 3×3 passes preserve the existing 25×25 dilation.
    outline = mask
    small_filter = ImageFilter.MaxFilter(3)
    for _ in range(12):
        outline = outline.filter(small_filter)
    return outline


def _draw_antialiased_balloon(
    image: Image.Image,
    bounds: tuple[int, int, int, int],
    tail: dict[str, object] | None,
) -> None:
    """Draw one seamless supersampled balloon and composite it onto the panel."""
    scale = BALLOON_SUPERSAMPLE
    image_width, image_height = image.size
    x0, y0, x1, y1 = bounds
    points = [(float(x0), float(y0)), (float(x1), float(y1))]
    if tail is not None:
        base = tail.get("base")
        control = tail.get("control")
        tip_value = tail.get("tip")
        if (
            not isinstance(base, list)
            or not isinstance(control, list)
            or not isinstance(tip_value, list)
        ):
            raise ValueError("tail geometry has an invalid point record")
        points.extend(tuple(point) for point in base)
        points.extend(tuple(point) for side in control for point in side)
        points.append(tuple(tip_value))
    margin = 5
    left = max(0, math.floor(min(x for x, _ in points)) - margin)
    top = max(0, math.floor(min(y for _, y in points)) - margin)
    right = min(image_width, math.ceil(max(x for x, _ in points)) + margin + 1)
    bottom = min(image_height, math.ceil(max(y for _, y in points)) + margin + 1)
    mask = Image.new("L", ((right - left) * scale, (bottom - top) * scale), 0)
    mask_draw = ImageDraw.Draw(mask)

    def scaled_point(point: tuple[float, float]) -> tuple[int, int]:
        return round((point[0] - left) * scale), round((point[1] - top) * scale)

    if tail is not None:
        silhouette = _tail_polygon(tail)
        if silhouette is None:
            raise ValueError("tail geometry has an invalid point record")
        mask_draw.polygon(tuple(scaled_point(point) for point in silhouette), fill=255)
    mask_draw.ellipse(
        ((x0 - left) * scale, (y0 - top) * scale, (x1 - left) * scale, (y1 - top) * scale),
        fill=255,
    )

    # Expand the merged silhouette before downsampling. This avoids the seam,
    # doubled edge, and jagged notch produced by outlining two separate shapes.
    outline = _expand_balloon_outline(mask)
    resample = Image.Resampling.LANCZOS
    local_size = (right - left, bottom - top)
    mask = mask.resize(local_size, resample)
    outline = outline.resize(local_size, resample)
    image.paste((15, 15, 15, 255), (left, top), outline)
    image.paste((255, 255, 255, 255), (left, top), mask)


def _item_font(
    draw: ImageDraw.ImageDraw,
    item: dict,
    rect: dict[str, int],
) -> ImageFont.FreeTypeFont:
    kind = item.get("kind")
    content = display_content(kind, item.get("content", ""))
    is_sfx_item = kind == "sfx"
    # SFX is display typography: it starts far larger than dialogue and is drawn in
    # the bold face, because an effect the size of a spoken line reads as a caption
    # rather than as a sound.
    #
    # Typography preflight authorized these glyphs against the regular face, since
    # emphasis parsing never marks an SFX span bold. The bold face covers exactly
    # the same repertoire today, and `_font_runs` falls back per character anyway,
    # so nothing can reach a `.notdef`; a font policy that changed that would need
    # preflight to resolve the SFX role the way the renderer does.
    sizes = SFX_FONT_SIZES if is_sfx_item else range(42, 23, -2)
    for size in sizes:
        font = _load_font(size, bold=is_sfx_item)
        layout = _layout_styled_text(
            draw,
            content,
            font,
            _sfx_text_width(rect["width"], font)
            if is_sfx_item
            else _text_wrap_width(kind, rect["width"]),
            emphasis=kind == "dialogue",
        )
        if layout is None:
            continue
        if kind == "dialogue":
            box_width, box_height = _balloon_box(layout)
            if box_width <= rect["width"] and box_height <= rect["height"]:
                return font
        elif is_sfx_item:
            inset = SFX_PADDING + _sfx_stroke_width(font)
            if (
                math.ceil(layout.width) + 2 * inset <= rect["width"]
                and layout.height + 2 * inset <= rect["height"]
            ):
                return font
        elif layout.height <= rect["height"] - 2 * _text_padding(kind):
            return font
    item_id = item.get("id", "unknown")
    raise ValueError(f"text item {item_id} does not fit inside the panel")


def render_text_item(
    draw: ImageDraw.ImageDraw,
    item: dict,
    rect: dict,
    font: ImageFont.FreeTypeFont,
    character_bible: list[dict],
    *,
    canvas: Image.Image,
) -> None:
    """Draw one validated text item inside a rectangle on the supplied canvas."""
    kind = item.get("kind")
    content = display_content(kind, item.get("content", ""))
    if not content:
        raise ValueError(f"text item {item.get('id', 'unknown')} has empty content")
    if kind not in {"dialogue", "caption", "sfx"}:
        raise ValueError(f"text item {item.get('id', 'unknown')} has unknown kind")
    if kind == "dialogue":
        _resolve_speaker(character_bible, item.get("speaker"))
    # Generated SFX is the image model's to draw, so the renderer leaves the
    # artwork byte-exact and records the effect's origin instead of overdrawing it.
    # Only SFX the storyboard hands to deterministic lettering is drawn here.
    if kind == "sfx" and not is_deterministic_sfx(item):
        return

    image_width, image_height = canvas.size
    x0 = max(0, int(rect["x"]))
    y0 = max(0, int(rect["y"]))
    x1 = min(image_width - 1, x0 + max(1, int(rect["width"])))
    y1 = min(image_height - 1, y0 + max(1, int(rect["height"])))
    bounded = {"x": x0, "y": y0, "width": x1 - x0, "height": y1 - y0}
    padding = _text_padding(kind)
    layout = _layout_styled_text(
        draw,
        content,
        font,
        _sfx_text_width(bounded["width"], font)
        if kind == "sfx"
        else _text_wrap_width(kind, bounded["width"]),
        emphasis=kind == "dialogue",
    )
    if layout is None:
        raise ValueError(f"text item {item.get('id', 'unknown')} cannot be wrapped")
    text_height = layout.height
    text_y = y0 + max(padding, (bounded["height"] - text_height) / 2)
    if kind == "caption":
        text_y = y0 + max(0, (bounded["height"] - text_height) / 2)

    if kind == "dialogue":
        tail = item.get("speaker_anchor")
        voice_source = item.get("voice_source")
        if (
            isinstance(tail, list)
            and len(tail) == 2
            and all(isinstance(value, (int, float)) for value in tail)
        ):
            if not isinstance(voice_source, str):
                raise ValueError("dialogue voice source must be human or device")
            tail_geometry = _organic_tail_geometry(
                bounded | {"x": x0, "y": y0},
                tail,
                image_width,
                image_height,
                voice_source,
            )
            _draw_antialiased_balloon(canvas, (x0, y0, x1, y1), tail_geometry)
        else:
            _draw_antialiased_balloon(canvas, (x0, y0, x1, y1), None)
        assert layout is not None
        _draw_styled_layout(
            draw,
            layout,
            x0 + bounded["width"] / 2,
            text_y,
            (10, 10, 10, 255),
        )
    elif kind == "caption":
        draw.rectangle(
            (x0, y0, x1, y1),
            fill=(255, 255, 255, 200),
            outline=(15, 15, 15, 200),
            width=2,
        )
        assert layout is not None
        _draw_styled_layout(
            draw,
            layout,
            x0 + bounded["width"] / 2,
            text_y,
            (15, 15, 15, 255),
        )
    else:
        # Lettered SFX is outlined display type drawn straight onto the artwork:
        # no balloon, no strip, nothing hiding the panel behind it. The keyline is
        # what makes it survive both a bright sky and a dark interior.
        assert layout is not None
        _draw_styled_layout(
            draw,
            layout,
            x0 + bounded["width"] / 2,
            text_y,
            SFX_FILL,
            stroke_width=_sfx_stroke_width(font),
            stroke_fill=SFX_STROKE_FILL,
        )


def _validate_decoded_pixels(size: tuple[int, int], path: Path) -> None:
    """Reject panel images whose decoded pixel count exceeds the project cap."""
    width, height = size
    if width * height > MAX_DECODED_PIXELS:
        raise ValueError(f"panel exceeds the {MAX_DECODED_PIXELS} pixel decode limit: {path}")


def letter_panel(
    output_path: str,
    panel_width: int,
    panel_height: int,
    text_items: list[dict],
    character_bible: list[dict],
    *,
    source_bytes: bytes | None = None,
) -> dict:
    """Letter a panel atomically and return a compact output summary."""
    if (
        not isinstance(panel_width, int)
        or not isinstance(panel_height, int)
        or panel_width <= 0
        or panel_height <= 0
    ):
        raise ValueError("panel dimensions must be positive integers")
    if not isinstance(text_items, list) or not isinstance(character_bible, list):
        raise TypeError("text_items and character_bible must be lists")
    path = Path(output_path)
    try:
        stream = io.BytesIO(source_bytes) if source_bytes is not None else open_path_nofollow(path)
        with stream, Image.open(stream) as source:
            _validate_decoded_pixels(source.size, path)
            base = ImageOps.exif_transpose(source).convert("RGBA")
            if base.size != (panel_width, panel_height):
                base = ImageOps.fit(
                    base, (panel_width, panel_height), method=Image.Resampling.LANCZOS
                )
    except (OSError, Image.DecompressionBombError, Image.DecompressionBombWarning) as error:
        detail = type(error).__name__
        errno_value = getattr(error, "errno", None)
        if errno_value is not None:
            detail += f" errno={errno_value}"
        raise ValueError(f"panel is not a readable image ({detail}): {path}") from error

    ordered = sorted(
        (dict(item) for item in text_items),
        key=lambda item: (item.get("priority", 0), str(item.get("id", ""))),
    )
    attributions = _panel_attributions(ordered, character_bible)
    for item in ordered:
        if item.get("kind") == "dialogue":
            if "tail_target" in item:
                raise ValueError(
                    "balloon-tail-migration-required: replace tail_target with "
                    "explicit voice_source and speaker_anchor"
                )
            if item.get("voice_source") not in {"human", "device"}:
                raise ValueError(
                    f"text item {item.get('id', 'unknown')} voice_source must be human or device"
                )
            speaker_anchor = item.get("speaker_anchor")
            if (
                not isinstance(speaker_anchor, list)
                or len(speaker_anchor) != 2
                or any(
                    isinstance(value, bool)
                    or not isinstance(value, (int, float))
                    or not math.isfinite(float(value))
                    or not 0 <= value <= 1
                    for value in speaker_anchor
                )
            ):
                raise ValueError(
                    f"text item {item.get('id', 'unknown')} speaker_anchor must be "
                    "finite normalized coordinates"
                )
        render_mode_issue = render_mode_problem(item)
        if render_mode_issue is not None:
            raise ValueError(
                f"text item {item.get('id', 'unknown')} render_mode {render_mode_issue}"
            )
        content = normalize_content(item.get("content", ""))
        kind = item.get("kind")
        limit = (
            {"dialogue": 32, "caption": 45, "sfx": 3}.get(kind) if isinstance(kind, str) else None
        )
        if limit is None:
            raise ValueError(f"text item {item.get('id', 'unknown')} has unknown kind")
        if not content or normalized_word_count(content) > limit:
            raise ValueError(f"text item {item.get('id', 'unknown')} exceeds its content limit")
        anchor = item.get("anchor", "top-left")
        if anchor not in ANCHORS:
            raise ValueError(f"text item {item.get('id', 'unknown')} has unknown anchor")
        item["content"] = content

    # Generated SFX still reserves nothing and still leaves the raster untouched.
    # SFX the storyboard routed to deterministic lettering is renderable like any
    # other item, so it is placed, reserved, and reported as a placement.
    renderable = [
        item for item in ordered if item.get("kind") != "sfx" or is_deterministic_sfx(item)
    ]
    rendered_text_count = len(renderable)
    sfx_items_total = [item for item in ordered if item.get("kind") == "sfx"]
    lettered_sfx_count = len([item for item in sfx_items_total if is_deterministic_sfx(item)])
    word_count = sum(normalized_word_count(item["content"]) for item in ordered)
    placements: list[dict[str, object]] = []
    summary = {
        "font_used": str(_font_path(_load_font(12))),
        "lettered_path": str(path),
        "lettered_sfx_count": lettered_sfx_count,
        "rendered_text_count": rendered_text_count,
        "sfx_count": len(sfx_items_total),
        "text_count": len(ordered),
        "word_count": word_count,
        "placements": placements,
    }
    if rendered_text_count == 0:
        encoded = io.BytesIO()
        base.convert("RGB").save(encoded, format="PNG", optimize=False, compress_level=9)
        atomic_write_bytes(path, encoded.getvalue())
        return summary

    canvas = base.copy()
    draw = ImageDraw.Draw(canvas, "RGBA")
    occupied: list[tuple[dict[str, int], object, dict[str, object] | None]] = []
    for reading_order, item in enumerate(renderable, 1):
        requested = item.get("anchor", "top-left")
        start = ANCHORS.index(requested)
        rect = None
        font = None
        selected_anchor = None
        selected_tail_geometry = None
        last_tail_error: ValueError | None = None
        for offset in range(len(ANCHORS)):
            candidate_anchor = ANCHORS[(start + offset) % len(ANCHORS)]
            candidate = _anchor_rect(candidate_anchor, panel_width, panel_height)
            candidate_item = dict(item)
            candidate_item["anchor"] = candidate_anchor
            candidate_font = _item_font(draw, candidate_item, candidate)
            fitted = _fitted_item_rect(draw, candidate_item, candidate, candidate_font)
            if any(_overlap(fitted, prior_box) for prior_box, _, _ in occupied):
                continue
            candidate_tail_geometry = None
            tail_anchor = item.get("speaker_anchor")
            voice_source = item.get("voice_source")
            if (
                item.get("kind") == "dialogue"
                and isinstance(tail_anchor, list)
                and len(tail_anchor) == 2
                and all(isinstance(value, (int, float)) for value in tail_anchor)
            ):
                if not isinstance(voice_source, str):
                    raise ValueError("dialogue voice source must be human or device")
                try:
                    candidate_tail_geometry = _organic_tail_geometry(
                        fitted,
                        tail_anchor,
                        panel_width,
                        panel_height,
                        voice_source,
                    )
                except ValueError as error:
                    last_tail_error = error
                    continue
            if candidate_tail_geometry is not None and any(
                prior_kind == "dialogue"
                and prior_tail is not None
                and _tail_intersects_ellipse(candidate_tail_geometry, prior_box)
                for prior_box, prior_kind, prior_tail in occupied
            ):
                continue
            if candidate_tail_geometry is not None and any(
                prior_kind == "dialogue"
                and prior_tail is not None
                and _tail_intersects_tail(candidate_tail_geometry, prior_tail)
                for _, prior_kind, prior_tail in occupied
            ):
                continue
            if item.get("kind") == "dialogue" and any(
                prior_kind == "dialogue"
                and prior_tail is not None
                and _tail_intersects_ellipse(prior_tail, fitted)
                for prior_box, prior_kind, prior_tail in occupied
            ):
                continue
            rect = fitted
            font = candidate_font
            selected_anchor = candidate_anchor
            selected_tail_geometry = candidate_tail_geometry
            break
        if rect is None:
            placement_error = ValueError(
                f"text item {item.get('id', 'unknown')} has no non-overlapping placement"
            )
            if last_tail_error is not None:
                raise placement_error from last_tail_error
            raise placement_error
        assert font is not None
        assert selected_anchor is not None
        render_text_item(draw, item, rect, font, character_bible, canvas=canvas)
        display = display_content(item.get("kind"), item.get("content", ""))
        # SFX is laid out with emphasis parsing disabled, so its runs are recorded
        # from the same path that drew them: reporting `**` spans the renderer
        # never honoured would make the geometry record disagree with the raster.
        drawn_runs = (
            _font_runs(display, _font_size(font), primary=font)
            if item.get("kind") == "sfx"
            else _styled_font_runs(display, font)
        )
        font_runs = [
            {
                "font_id": _font_path(run_font).name,
                "style": ("bold" if _font_path(run_font) == FONT_PATH_BOLD else "regular"),
                "text": run_text,
            }
            for run_text, run_font in drawn_runs
        ]
        tail_geometry = selected_tail_geometry
        item_id = item.get("id")
        attribution = attributions.get(item_id) if isinstance(item_id, str) else None
        placements.append(
            {
                "anchor": selected_anchor,
                "attribution": attribution,
                "box": {key: int(rect[key]) for key in ("x", "y", "width", "height")},
                "font_runs": font_runs,
                "id": item_id,
                "kind": item.get("kind"),
                "reading_order": reading_order,
                "tail": tail_geometry,
            }
        )
        occupied.append((rect, item.get("kind"), tail_geometry))

    encoded = io.BytesIO()
    canvas.convert("RGB").save(encoded, format="PNG", optimize=False, compress_level=9)
    atomic_write_bytes(path, encoded.getvalue())
    return summary


def _letter_project_with_summaries(
    project_dir: Path,
) -> tuple[list[Path], list[dict]]:
    """Letter a consistent project snapshot and collect outputs plus summaries."""
    project_dir = Path(project_dir)
    # Fail fast on an unreadable/unsupported manifest before taking the lock
    # (and creating its lock file) -- but only when no leftover journal could
    # explain that manifest as a partial publication. With a journal present,
    # the locked section recovers first and only then reads the manifest.
    if not any((project_dir / "logs/transactions").glob("*/journal.json")):
        read_project_manifest(project_dir.resolve(strict=True) / "project.json")
    with ProjectLock(project_dir, timeout=PROJECT_OPERATION_LOCK_TIMEOUT):
        return _letter_project_with_summaries_locked(project_dir)


def _letter_project_with_summaries_locked(
    project_dir: Path,
) -> tuple[list[Path], list[dict]]:
    """Build and publish lettering artifacts while holding the project lock."""
    project_dir = Path(project_dir)
    # Recover before reading manifest/storyboard/clean panels, so geometry
    # bindings digest the recovered inputs, not a partial publication.
    ProjectTransaction.recover(project_dir)
    read_project_manifest(project_dir.resolve(strict=True) / "project.json")
    storyboard_relative = "plan/storyboard.json"
    storyboard_path = contained_project_path(project_dir, storyboard_relative, must_exist=True)
    storyboard_bytes = read_contained_bytes(
        project_dir, storyboard_relative, max_bytes=MAX_JSON_BYTES
    )
    storyboard_value = loads_bounded_json(storyboard_bytes, source=storyboard_path.name)
    if not isinstance(storyboard_value, dict):
        raise ValueError(f"expected a JSON object: {storyboard_path}")
    storyboard = cast(dict[str, object], storyboard_value)
    storyboard_sha256 = hashlib.sha256(storyboard_bytes).hexdigest()
    pages = storyboard.get("pages")
    if not isinstance(pages, list) or not pages:
        raise ValueError("storyboard pages must be a non-empty array")
    panels: list[dict] = []
    for page_index, page in enumerate(pages):
        if not isinstance(page, dict):
            raise ValueError(f"storyboard page {page_index + 1} must be an object")
        page_panels = page.get("panels")
        if not isinstance(page_panels, list) or not page_panels:
            raise ValueError(f"storyboard page {page_index + 1} panels must be a non-empty array")
        for panel_index, panel in enumerate(page_panels):
            if not isinstance(panel, dict):
                raise ValueError(
                    f"storyboard page {page_index + 1} panel {panel_index + 1} must be an object"
                )
            panel_id = panel.get("id")
            if (
                not isinstance(panel_id, str)
                or re.fullmatch(r"p[0-9]{2}-[0-9]{2}", panel_id) is None
            ):
                raise ValueError(
                    f"storyboard page {page_index + 1} panel {panel_index + 1} has an invalid ID"
                )
            if not isinstance(panel.get("text"), list):
                raise ValueError(f"storyboard panel {panel_id} text must be an array")
            panels.append(panel)
    bible = read_json(
        contained_project_path(project_dir, "plan/character-bible.json", must_exist=True)
    ).get("characters")
    if not isinstance(bible, list) or any(not isinstance(character, dict) for character in bible):
        raise ValueError("character bible characters must be an array of objects")

    font_policy: dict[str, object] = {
        "regular": FONT_PATH,
        "bold": FONT_PATH_BOLD,
        "fallback": FONT_PATH_FALLBACK,
        SCRIPT_EXTENSION_KEY: dict(SCRIPT_FONT_EXTENSIONS),
    }
    preflights: dict[str, dict[str, object]] = {}
    for panel in panels:
        preflights[panel["id"]] = preflight_text_items(panel.get("text", []), font_policy)

    outputs: list[Path] = []
    summaries: list[dict] = []
    staged: list[tuple[str, bytes, bytes, bytes, dict]] = []
    with tempfile.TemporaryDirectory(prefix="comic-sol-lettering-") as temporary:
        temporary_root = Path(temporary)
        for panel in panels:
            panel_id = panel["id"]
            canonical_source = f"panels/{panel_id}/clean.png"
            legacy_source = f"panels/clean/{panel_id}.png"
            source_relative = (
                canonical_source
                if contained_project_path(project_dir, canonical_source).is_file()
                else legacy_source
            )
            try:
                source = contained_project_path(project_dir, source_relative, must_exist=True)
                source_bytes = read_contained_bytes(project_dir, source_relative)
                with Image.open(io.BytesIO(source_bytes)) as image:
                    _validate_decoded_pixels(image.size, source)
                    image.load()
                    width, height = image.size
            except (
                OSError,
                SyntaxError,
                Image.DecompressionBombError,
                Image.DecompressionBombWarning,
            ) as error:
                raise ValueError(f"panel {panel_id} is not a readable image") from error
            staged_path = temporary_root / f"{panel_id}.png"
            summary = letter_panel(
                str(staged_path),
                width,
                height,
                panel.get("text", []),
                bible,
                source_bytes=source_bytes,
            )
            destination_relative = f"panels/{panel_id}/lettered.png"
            destination = contained_project_path(project_dir, destination_relative)
            summary["lettered_path"] = str(destination)
            lettered_payload = staged_path.read_bytes()
            preflight = preflights[panel_id]
            geometry: dict[str, object] = {
                "bindings": {
                    "clean_path": source_relative,
                    "clean_sha256": hashlib.sha256(source_bytes).hexdigest(),
                    "font_policy_sha256": preflight["font_policy_sha256"],
                    "storyboard_path": "plan/storyboard.json",
                    "storyboard_sha256": storyboard_sha256,
                    "typography_sha256": hashlib.sha256(
                        canonical_artifact_bytes(preflight)
                    ).hexdigest(),
                },
                "items": summary["placements"],
                "kind": "lettering-geometry",
                "lettered": {
                    "path": destination_relative,
                    "sha256": hashlib.sha256(lettered_payload).hexdigest(),
                },
                "panel_id": panel_id,
                "schema_version": LETTERING_GEOMETRY_SCHEMA_VERSION,
                # Which SFX the image model was asked to bake into the artwork and
                # which this engine drew, recorded next to the placements so a
                # reviewer can attribute a suspect effect without guessing.
                "sfx": sfx_provenance(panel, summary["placements"]),
            }
            geometry["geometry_sha256"] = lettering_geometry_hash(geometry)
            # Also reported in the run summary, so a flag is visible in the output
            # of the command that lettered the panel rather than only inside an
            # artifact somebody has to know to open.
            summary["sfx_flags"] = cast(dict[str, object], geometry["sfx"])["flags"]
            staged.append(
                (
                    panel_id,
                    lettered_payload,
                    canonical_artifact_bytes(preflight),
                    canonical_artifact_bytes(geometry),
                    summary,
                )
            )

        with ProjectTransaction(project_dir, "lettering") as transaction:
            for panel_id, image_payload, preflight_payload, geometry_payload, _ in staged:
                transaction.stage_bytes(f"panels/{panel_id}/lettered.png", image_payload)
                transaction.stage_bytes(f"panels/{panel_id}/typography.json", preflight_payload)
                transaction.stage_bytes(f"panels/{panel_id}/lettering.json", geometry_payload)
            transaction.commit()

        for panel_id, _, _, _, summary in staged:
            outputs.append(
                contained_project_path(
                    project_dir, f"panels/{panel_id}/lettered.png", must_exist=True
                )
            )
            summaries.append(summary)
    return outputs, summaries


def letter_project(project_dir: Path) -> list[Path]:
    """Letter every accepted project panel and return its output paths."""
    outputs, _ = _letter_project_with_summaries(project_dir)
    return outputs


class _LetteringArgumentParser(argparse.ArgumentParser):
    def error(self, message: str) -> Never:
        raise ValueError(f"invalid invocation: {message}")


def _build_parser() -> argparse.ArgumentParser:
    parser = _LetteringArgumentParser(prog="letter_panels.py")
    parser.add_argument("project_dir", type=Path)
    parser.add_argument("--font", type=Path, default=DEFAULT_FONT_PATH)
    parser.add_argument(
        "--font-script",
        action="append",
        default=[],
        metavar="SCRIPT=PATH",
        help=(
            "Face serving one script, for example han=NotoSansSC-Regular.ttf. "
            "Repeatable. Run font_coverage.py to list script names and coverage."
        ),
    )
    return parser


def _parse_script_extensions(entries: list[str]) -> dict[str, Path]:
    """Parse ``SCRIPT=PATH`` extension arguments into a loadable font mapping."""
    extensions: dict[str, Path] = {}
    for entry in entries:
        script, separator, value = str(entry).partition("=")
        script, value = script.strip(), value.strip()
        if not separator or not script or not value:
            raise ValueError(f"font script override must be SCRIPT=PATH: {entry}")
        if script in extensions:
            raise ValueError(f"font script override is duplicated: {script}")
        path = Path(value)
        try:
            _load_font_path(str(path), 12)
        except OSError as error:
            raise ValueError(
                f"font script override {script} is not a readable TrueType/OpenType file: {path}"
            ) from error
        extensions[script] = path
    return extensions


def main(argv: list[str] | None = None) -> int:
    global FONT_PATH, SCRIPT_FONT_EXTENSIONS
    previous_font = FONT_PATH
    previous_extensions = SCRIPT_FONT_EXTENSIONS
    try:
        arguments = _build_parser().parse_args(argv)
        try:
            _load_font_path(str(arguments.font), 12)
        except OSError as error:
            raise ValueError(
                f"font is not a readable TrueType/OpenType file: {arguments.font}"
            ) from error
        FONT_PATH = arguments.font
        # Preflight rejects a script that cannot be lettered even with a covering
        # face, so an unusable override fails before any output is written.
        SCRIPT_FONT_EXTENSIONS = _parse_script_extensions(arguments.font_script)
        _, summaries = _letter_project_with_summaries(arguments.project_dir)
        print(json.dumps(summaries, ensure_ascii=False, indent=2, sort_keys=True))
        return 0
    except (OSError, TypeError, ValueError, json.JSONDecodeError) as error:
        print(f"ERROR {type(error).__name__}: {error}", file=sys.stderr)
        return 1
    finally:
        FONT_PATH = previous_font
        SCRIPT_FONT_EXTENSIONS = previous_extensions


if __name__ == "__main__":
    raise SystemExit(main())
