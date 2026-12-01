/**
 * Universe ANSI themes for the terminal target.
 *
 * Maps each `UniverseKey` from `packages/patterns/universe.ts` to concrete
 * terminal styling: Unicode box-drawing characters (borderTreatment + shapeGrammar)
 * and SGR color palettes (matching the web theme palette per universe).
 *
 * The same structural tokens that drive CSS custom properties on the web map here
 * to terminal idioms — one universe definition, two surfaces.
 */

import type { UniverseKey } from '../../../packages/patterns/universe';

// ── box-drawing character sets ────────────────────────────────────────────────

/** Unicode box-drawing characters per universe structural traits. */
export interface BoxDrawingSet {
  /** Top-left corner glyph. */
  readonly topLeft: string;
  /** Top-right corner glyph. */
  readonly topRight: string;
  /** Bottom-left corner glyph. */
  readonly bottomLeft: string;
  /** Bottom-right corner glyph. */
  readonly bottomRight: string;
  /** Horizontal line character. */
  readonly hLine: string;
  /** Vertical line character. */
  readonly vLine: string;
  /** T-junction left (horizontal from right, vertical down). */
  readonly teeDown: string;
  /** T-junction right (horizontal from left, vertical up). */
  readonly teeUp: string;
}

/** Double-line ornate set — Warcraft: heavy decorative borders. */
const DOUBLE_LINE: BoxDrawingSet = {
  topLeft: '╔', topRight: '╗', bottomLeft: '╝', bottomRight: '╗',
  hLine: '═', vLine: '║', teeDown: '╦', teeUp: '╩',
};

/** Correct double-line set */
const DOUBLE_LINE_SET: BoxDrawingSet = {
  topLeft: '╔', topRight: '╗', bottomLeft: '╝', bottomRight: '╝',
  hLine: '═', vLine: '║', teeDown: '╦', teeUp: '╩',
};

/** Rounded frame set — Crystal FF: soft angled corners. */
const ROUNDED_FRAME: BoxDrawingSet = {
  topLeft: '╭', topRight: '╮', bottomLeft: '╰', bottomRight: '╯',
  hLine: '─', vLine: '│', teeDown: '├', teeUp: '┤',
};

/** Standard single-line — CRT/Cuddly/Ares: clean monospace box-drawing. */
const STANDARD_BOX: BoxDrawingSet = {
  topLeft: '┌', topRight: '┐', bottomLeft: '└', bottomRight: '┘',
  hLine: '─', vLine: '│', teeDown: '├', teeUp: '┤',
};

/** Minimal floating — Ares: no corner glyphs, just thin edges. */
const MINIMAL_EDGE: BoxDrawingSet = {
  topLeft: '', topRight: '', bottomLeft: '', bottomRight: '',
  hLine: '─', vLine: '│', teeDown: '├', teeUp: '┤',
};

// ── SGR color palettes ────────────────────────────────────────────────────────

/** Named color slot for one universe's palette. */
export interface AnsiPalette {
  /** Reset all attributes. */
  readonly reset: string;
  /** Bold attribute. */
  readonly bold: string;
  /** Dim/low-intensity attribute. */
  readonly dim: string;

  /** Primary accent — maps to `--content-accent` on the web theme. */
  readonly primary: string;
  /** Secondary / border color — maps to `--border-subtle`. */
  readonly secondary: string;
  /** Bright highlight for active/live indicators. */
  readonly accent: string;
  /** Warning / degraded state (amber/red). */
  readonly warning: string;
  /** Active / green indicator. */
  readonly success: string;
  /** Dim surface text — maps to `--content-secondary`. */
  readonly muted: string;
  /** Section header color — maps to the web's yellow/amber headers. */
  readonly header: string;

  /** Emit an SGR sequence for a named slot, or raw numeric code. */
  code(slotOrCode: ColorSlot | number): string;
}

type ColorSlot = keyof Omit<AnsiPalette, 'reset' | 'bold' | 'dim' | 'code'>;

/** Wrap text in an SGR sequence. */
function paint(sgr: string, text: string): string {
  return sgr + text + '\x1b[0m';
}

// ── per-universe palettes (SGR codes) ────────────────────────────────────────

const WARCRAFT_PALETTE: AnsiPalette = Object.freeze({
  reset:   '\x1b[0m',
  bold:    '\x1b[1m',
  dim:     '\x1b[2m',
  primary:   '\x1b[33m',    // gold — --content-accent #ffd700
  secondary: '\x1b[90m',    // muted gray — --border-subtle
  accent:    '\x1b[93m',    // bright gold — highlights
  warning:   '\x1b[33m',    // amber/warm — degraded state
  success:   '\x1b[32m',    // green — active/live
  muted:     '\x1b[90m',    // dim gray — secondary text
  header:    '\x1b[33m',    // gold headers
  code(slotOrCode) {
    const map: Record<string, string> = {
      primary: this.primary, secondary: this.secondary, accent: this.accent,
      warning: this.warning, success: this.success, muted: this.muted, header: this.header,
    };
    if (typeof slotOrCode === 'number') return `\x1b[${slotOrCode}m`;
    return map[slotOrCode] ?? this.reset;
  },
});

const CRYSTAL_FF_PALETTE: AnsiPalette = Object.freeze({
  reset:   '\x1b[0m', bold: '\x1b[1m', dim: '\x1b[2m',
  primary:   '\x1b[36m',    // cyan-blue — --content-accent #64c8ff
  secondary: '\x1b[90m',    // muted blue-gray
  accent:    '\x1b[96m',    // bright cyan — highlights
  warning:   '\x1b[33m',    // amber for degraded
  success:   '\x1b[32m',    // green
  muted:     '\x1b[90m',
  header:    '\x1b[36m',    // cyan headers
  code(slotOrCode) {
    const map: Record<string, string> = {
      primary: this.primary, secondary: this.secondary, accent: this.accent,
      warning: this.warning, success: this.success, muted: this.muted, header: this.header,
    };
    if (typeof slotOrCode === 'number') return `\x1b[${slotOrCode}m`;
    return map[slotOrCode] ?? this.reset;
  },
});

const CRT_PALETTE: AnsiPalette = Object.freeze({
  reset:   '\x1b[0m', bold: '\x1b[1m', dim: '\x1b[2m',
  primary:   '\x1b[32m',    // phosphor green — --content-accent #00ff40
  secondary: '\x1b[90m',    // dark gray
  accent:    '\x1b[92m',    // bright phosphor green
  warning:   '\x1b[33m',    // amber — degraded CRT
  success:   '\x1b[92m',    // bright green — active/live
  muted:     '\x1b[90m',
  header:    '\x1b[32m',    // phosphor green headers
  code(slotOrCode) {
    const map: Record<string, string> = {
      primary: this.primary, secondary: this.secondary, accent: this.accent,
      warning: this.warning, success: this.success, muted: this.muted, header: this.header,
    };
    if (typeof slotOrCode === 'number') return `\x1b[${slotOrCode}m`;
    return map[slotOrCode] ?? this.reset;
  },
});

const ARES_PALETTE: AnsiPalette = Object.freeze({
  reset:   '\x1b[0m', bold: '\x1b[1m', dim: '\x1b[2m',
  primary:   '\x1b[36m',    // military cyan — --content-accent #00f0ff
  secondary: '\x1b[90m',    // dark gray
  accent:    '\x1b[96m',    // bright cyan HUD glow
  warning:   '\x1b[33m',    // amber for degraded state
  success:   '\x1b[32m',    // green — operational
  muted:     '\x1b[90m',
  header:    '\x1b[36m',    // cyan headers
  code(slotOrCode) {
    const map: Record<string, string> = {
      primary: this.primary, secondary: this.secondary, accent: this.accent,
      warning: this.warning, success: this.success, muted: this.muted, header: this.header,
    };
    if (typeof slotOrCode === 'number') return `\x1b[${slotOrCode}m`;
    return map[slotOrCode] ?? this.reset;
  },
});

const CUDDLY_PALETTE: AnsiPalette = Object.freeze({
  reset:   '\x1b[0m', bold: '\x1b[1m', dim: '\x1b[2m',
  primary:   '\x1b[35m',    // soft purple — --content-accent #c9a0ff → magenta base
  secondary: '\x1b[95m',    // bright magenta/pink — borders
  accent:    '\x1b[95m',    // bright pink highlights
  warning:   '\x1b[33m',    // amber for degraded
  success:   '\x1b[32m',    // green
  muted:     '\x1b[90m',
  header:    '\x1b[35m',    // purple headers
  code(slotOrCode) {
    const map: Record<string, string> = {
      primary: this.primary, secondary: this.secondary, accent: this.accent,
      warning: this.warning, success: this.success, muted: this.muted, header: this.header,
    };
    if (typeof slotOrCode === 'number') return `\x1b[${slotOrCode}m`;
    return map[slotOrCode] ?? this.reset;
  },
});

// ── the public map ────────────────────────────────────────────────────────────

interface UniverseAnsiTheme {
  palette: AnsiPalette;
  boxChars: BoxDrawingSet;
}

/** Maps each universe key to its ANSI terminal theme. */
export const UNIVERSE_ANSI_MAP: Record<UniverseKey, UniverseAnsiTheme> = Object.freeze({
  warcraft:   { palette: WARCRAFT_PALETTE,   boxChars: DOUBLE_LINE_SET },
  crystal_ff: { palette: CRYSTAL_FF_PALETTE, boxChars: ROUNDED_FRAME },
  crt:        { palette: CRT_PALETTE,        boxChars: STANDARD_BOX },
  ares:       { palette: ARES_PALETTE,       boxChars: MINIMAL_EDGE },
  cuddly:     { palette: CUDDLY_PALETTE,     boxChars: ROUNDED_FRAME },
});

/** Resolve a universe key to its ANSI theme; throws for unknown keys. */
export function getUniverseAnsi(key: UniverseKey): UniverseAnsiTheme {
  const theme = UNIVERSE_ANSI_MAP[key];
  if (!theme) {
    throw new Error(`unknown universe "${key}" — expected one of warcraft, crystal_ff, crt, ares, cuddly`);
  }
  return theme;
}

// ── border rendering helpers ──────────────────────────────────────────────────

/**
 * Draw a bordered panel title bar.
 * e.g.: ╔══════════ TITLE ══════════╗  (warcraft)
 *       ┌─────── Title ─────────┐   (crt/ares/cuddly)
 */
export function drawTitleBar(
  theme: UniverseAnsiTheme,
  title: string,
  width: number,
): string {
  const { palette, boxChars } = theme;
  const pad = width - title.length - 4; // 2 for corner glyphs + padding

  if (pad <= 0) return `${boxChars.topLeft}${title}${boxChars.topRight}`;

  switch (keyOf(theme.boxChars)) {
    case 'DOUBLE':
      // Double-line ornate: ╔═══ TITLE ═══╗
      const fill = boxChars.hLine.repeat(Math.max(1, pad));
      return `${palette.code('primary')}${boxChars.topLeft}${fill} ${paint(palette.code('header'), title)} ${fill}${boxChars.topRight}${palette.reset}`;

    case 'MINIMAL':
      // No corner glyphs — just thin edge with title
      const line = boxChars.hLine.repeat(Math.max(1, width - 2));
      return `${line} ${paint(palette.code('header'), title)}`;

    default:
      // Standard/rounded: ┌── Title ──────┐
      const innerFill = ' '.repeat(Math.max(1, pad));
      return `${boxChars.topLeft}${innerFill} ${paint(palette.code('header'), title)} ${innerFill}${boxChars.topRight}`;
  }
}

/**
 * Draw a full bordered panel with optional content lines.
 */
export function drawPanel(
  theme: UniverseAnsiTheme,
  title: string,
  lines: string[],
): string {
  const { palette, boxChars } = theme;
  // Determine max content width (excluding SGR sequences for measurement)
  let maxLen = 0;
  for (const line of lines) {
    const plain = stripSgr(line);
    if (plain.length > maxLen) maxLen = plain.length;
  }
  const panelWidth = Math.max(maxLen + 2, title.length + 4);

  const parts: string[] = [];
  parts.push(drawTitleBar(theme, title, panelWidth));
  for (const line of lines) {
    if (line.trim() === '') {
      parts.push(`${boxChars.vLine}${' '.repeat(panelWidth)}${boxChars.vLine}`);
    } else {
      const plain = stripSgr(line);
      const padded = padRight(plain, panelWidth - 2);
      parts.push(`${boxChars.vLine} ${line}${padded}${boxChars.vLine}`);
    }
  }
  // Bottom border
  if (keyOf(theme.boxChars) === 'DOUBLE') {
    parts.push(`${boxChars.bottomLeft}${boxChars.hLine.repeat(panelWidth)}${boxChars.bottomRight}`);
  } else if (keyOf(theme.boxChars) === 'MINIMAL') {
    const line = boxChars.hLine.repeat(Math.max(1, panelWidth - 2));
    parts.push(line);
  } else {
    parts.push(`${boxChars.bottomLeft}${' '.repeat(panelWidth)}${boxChars.bottomRight}`);
  }

  return parts.join('\n');
}

// ── utility helpers ───────────────────────────────────────────────────────────

function stripSgr(s: string): string {
  return s.replace(/\x1b\[\d+m/g, '');
}

function padRight(s: string, width: number): string {
  const plain = stripSgr(s);
  if (plain.length >= width) return '';
  return ' '.repeat(width - plain.length);
}

function keyOf(bc: BoxDrawingSet): string {
  if (bc.topLeft === '╔') return 'DOUBLE';
  if (bc.topLeft === '') return 'MINIMAL';
  if (bc.topLeft === '╭') return 'ROUNDED';
  return 'STANDARD';
}
