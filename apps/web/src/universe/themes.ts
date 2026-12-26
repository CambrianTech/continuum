/**
 * Universe theme mappings for the web target.
 *
 * Maps each `UniverseKey` from `packages/patterns/universe.ts` to concrete CSS
 * custom property values that override `theme.css`.  The mapping is consumed at
 * mount time: the host reads the current universe key, resolves its token map,
 * and applies it as inline styles on `:root`, replacing whatever was set by
 * theme.css for the affected variables.
 *
 * Only the tokens that CHANGE per universe are listed — all other tokens fall
 * back to theme.css defaults (the base dark-gradient + cyan aesthetic).  This
 * keeps each entry small and makes it obvious what structurally differs.
 */

import type { UniverseKey } from '../../../../packages/patterns/universe';

/** A CSS variable override map for one universe — keys are `--var-name`, values are the raw CSS value. */
export interface CssTokenMap {
  [key: string]: string;
}

// ── per-universe token maps ────────────────────────────────────────────────────

const WARCRAFT_TOKENS: CssTokenMap = {
  // Typography — heavy serif, embossed feel
  '--font-primary': "'Palatino Linotype', 'Book Antiqua', Palatino, Georgia, serif",
  '--font-mono': "'Courier New', Courier, monospace",

  // Spacing — dense_ornate: tight spacing with ornamental gaps
  '--spacing-xs': '3px',
  '--spacing-sm': '6px',
  '--spacing-md': '8px',
  '--spacing-lg': '12px',
  '--spacing-xl': '18px',

  // Border treatment — ornate_corners: gold bevels, heavy borders
  '--border-subtle': 'rgba(184, 150, 73, 0.3)',
  '--border-strong': 'rgba(212, 175, 56, 0.5)',
  '--border-accent': 'rgba(255, 215, 0, 0.6)',
  '--widget-border': 'linear-gradient(135deg, rgba(184, 150, 73, 0.7), rgba(139, 90, 43, 0.7))',

  // Backgrounds — dark fantasy palette
  '--background-primary': 'linear-gradient(135deg, #0a0806 0%, #1a120b 50%, #0f0c08 100%)',
  '--widget-surface-solid': '#1e1710',
  '--widget-content-background': 'rgba(25, 20, 14, 0.85)',
  '--widget-header-background': 'linear-gradient(90deg, #3d2b1f, #5c3a21)',
  '--sidebar-background': 'rgba(15, 12, 8, 0.97)',

  // Buttons — gold/bronze gradient
  '--button-primary-background': 'linear-gradient(135deg, #d4af37, #b8860b)',
  '--button-primary-background-hover': 'linear-gradient(135deg, #e6c24a, #d4af37)',

  // Accent — gold instead of cyan
  '--content-accent': '#ffd700',
  '--input-border-focus': 'rgba(255, 215, 0, 0.6)',
  '--message-user-background': 'rgba(212, 175, 56, 0.15)',
  '--message-user-border': 'rgba(212, 175, 56, 0.3)',

  // HUD — gold/bronze instruments
  '--hud-accent': 'rgba(255, 215, 0, 0.8)',
  '--hud-accent-dim': 'rgba(255, 215, 0, 0.6)',
  '--hud-accent-border': 'rgba(212, 175, 56, 0.4)',
  '--hud-accent-glow': 'rgba(255, 215, 0, 0.3)',

  // Radius — sharp_beveled: minimal rounding
  '--radius-sm': '2px',
  '--radius-md': '3px',
  '--radius-lg': '4px',
  '--radius-xl': '6px',

  // Meter hues — warm (gold/bronze/red) instead of cool cyan/green/purple
  '--meter-act': '#ffd700',
  '--meter-que': '#cd853f',
  '--meter-spd': '#b22222',
  '--meter-par': '#daa520',

  // Faculty hues — warm palette
  '--faculty-focus': '#ffd700',
  '--faculty-reason': '#daa520',
  '--faculty-recall': '#cd853f',
  '--faculty-act': '#b22222',

  // Ring speaking/thinking — warm tones
  '--ring-speaking': '#d4af37',
  '--ring-thinking': '#8b4513',
};

const CRYSTAL_FF_TOKENS: CssTokenMap = {
  // Typography — clean sans-serif with sharp angles
  '--font-primary': "'Segoe UI', 'Helvetica Neue', Arial, sans-serif",
  '--font-mono': "'Consolas', 'Monaco', monospace",

  // Spacing — spaced_grids: generous padding
  '--spacing-xs': '6px',
  '--spacing-sm': '10px',
  '--spacing-md': '14px',
  '--spacing-lg': '20px',
  '--spacing-xl': '30px',

  // Border treatment — gradient_frames: crystalline gradient borders
  '--border-subtle': 'rgba(173, 216, 230, 0.2)',
  '--border-strong': 'rgba(135, 206, 250, 0.4)',
  '--border-accent': 'rgba(100, 200, 255, 0.5)',
  '--widget-border': 'linear-gradient(135deg, rgba(173, 216, 230, 0.6), rgba(100, 200, 255, 0.8), rgba(173, 216, 230, 0.6))',

  // Backgrounds — crystalline blues
  '--background-primary': 'linear-gradient(135deg, #0a1628 0%, #0f2440 50%, #0d1e38 100%)',
  '--widget-surface-solid': '#122a4a',
  '--widget-content-background': 'rgba(18, 42, 74, 0.8)',
  '--widget-header-background': 'linear-gradient(90deg, #1e3a5f, #2d5a8f)',
  '--sidebar-background': 'rgba(10, 22, 40, 0.97)',

  // Buttons — blue crystal gradient
  '--button-primary-background': 'linear-gradient(135deg, #64c8ff, #3a8fd4)',
  '--button-primary-background-hover': 'linear-gradient(135deg, #7dd8ff, #4da0e6)',

  // Accent — bright cyan-blue
  '--content-accent': '#64c8ff',
  '--input-border-focus': 'rgba(100, 200, 255, 0.6)',
  '--message-user-background': 'rgba(100, 200, 255, 0.12)',
  '--message-user-border': 'rgba(100, 200, 255, 0.25)',

  // HUD — blue crystal instruments
  '--hud-accent': 'rgba(100, 200, 255, 0.8)',
  '--hud-accent-dim': 'rgba(100, 200, 255, 0.6)',
  '--hud-accent-border': 'rgba(100, 200, 255, 0.4)',
  '--hud-accent-glow': 'rgba(100, 200, 255, 0.3)',

  // Radius — angled_frames: slightly more than sharp but not round
  '--radius-sm': '4px',
  '--radius-md': '6px',
  '--radius-lg': '8px',
  '--radius-xl': '10px',

  // Meter hues — blues and teals
  '--meter-act': '#64c8ff',
  '--meter-que': '#3cb371',
  '--meter-spd': '#9370db',
  '--meter-par': '#daa520',

  // Faculty hues — cool blues/purples
  '--faculty-focus': '#64c8ff',
  '--faculty-reason': '#daa520',
  '--faculty-recall': '#3cb371',
  '--faculty-act': '#9370db',

  // Ring — crystalline blues
  '--ring-speaking': '#64c8ff',
  '--ring-thinking': '#4682b4',
};

const CRT_TOKENS: CssTokenMap = {
  // Typography — pixelated monospace
  '--font-primary': "'VT323', 'Courier New', monospace",
  '--font-mono': "'VT323', 'Courier New', monospace",

  // Spacing — compact_terminal: tight terminal-style line height
  '--spacing-xs': '2px',
  '--spacing-sm': '4px',
  '--spacing-md': '6px',
  '--spacing-lg': '8px',
  '--spacing-xl': '12px',

  // Border treatment — bezel_flicker: thick dark bezels, green phosphor glow
  '--border-subtle': 'rgba(0, 255, 0, 0.15)',
  '--border-strong': 'rgba(0, 255, 0, 0.3)',
  '--border-accent': 'rgba(0, 255, 64, 0.5)',
  '--widget-border': '1px solid rgba(0, 255, 0, 0.3)',

  // Backgrounds — CRT phosphor green on black
  '--background-primary': '#0a0a0a',
  '--widget-surface-solid': '#0d1a0d',
  '--widget-content-background': 'rgba(10, 26, 10, 0.9)',
  '--widget-header-background': 'linear-gradient(90deg, #1a3a1a, #0d1a0d)',
  '--sidebar-background': 'rgba(5, 15, 5, 0.98)',

  // Buttons — green phosphor
  '--button-primary-background': '#1a4a1a',
  '--button-primary-background-hover': '#2a6a2a',
  '--button-primary-text': '#00ff40',

  // Accent — bright phosphor green
  '--content-accent': '#00ff40',
  '--input-border-focus': 'rgba(0, 255, 64, 0.7)',
  '--message-user-background': 'rgba(0, 255, 64, 0.1)',
  '--message-user-border': 'rgba(0, 255, 64, 0.3)',

  // HUD — green phosphor instruments
  '--hud-accent': 'rgba(0, 255, 64, 0.9)',
  '--hud-accent-dim': 'rgba(0, 255, 64, 0.7)',
  '--hud-accent-border': 'rgba(0, 255, 64, 0.5)',
  '--hud-accent-glow': 'rgba(0, 255, 64, 0.4)',

  // Radius — rounded_rect: small rounding for CRT feel
  '--radius-sm': '3px',
  '--radius-md': '4px',
  '--radius-lg': '5px',
  '--radius-xl': '6px',

  // Meter hues — green spectrum
  '--meter-act': '#00ff40',
  '--meter-que': '#00cc33',
  '--meter-spd': '#99ff00',
  '--meter-par': '#66ff00',

  // Faculty hues — greens
  '--faculty-focus': '#00ff40',
  '--faculty-reason': '#00cc33',
  '--faculty-recall': '#99ff00',
  '--faculty-act': '#66ff00',

  // Ring — phosphor green
  '--ring-speaking': '#00ff40',
  '--ring-thinking': '#00aa2a',

  // Additional CRT effects — text shadow for phosphor glow
};

const ARES_TOKENS: CssTokenMap = {
  // Typography — clean monospace, high contrast
  '--font-primary': "'SF Mono', 'Consolas', 'Roboto Mono', monospace",
  '--font-mono': "'SF Mono', 'Consolas', 'Roboto Mono', monospace",

  // Spacing — minimal_ares: functional, tight whitespace
  '--spacing-xs': '3px',
  '--spacing-sm': '5px',
  '--spacing-md': '8px',
  '--spacing-lg': '10px',
  '--spacing-xl': '14px',

  // Border treatment — light_trail_edges: thin edges with glow
  '--border-subtle': 'rgba(255, 255, 255, 0.08)',
  '--border-strong': 'rgba(255, 255, 255, 0.15)',
  '--border-accent': 'rgba(0, 240, 255, 0.3)',
  '--widget-border': '1px solid rgba(0, 240, 255, 0.2)',

  // Backgrounds — military-grade dark grey with blue accent
  '--background-primary': '#080c10',
  '--widget-surface-solid': '#0e1318',
  '--widget-content-background': 'rgba(14, 19, 24, 0.9)',
  '--widget-header-background': 'linear-gradient(90deg, #1a2530, #0e1318)',
  '--sidebar-background': 'rgba(6, 10, 14, 0.97)',

  // Buttons — military grey with blue edge
  '--button-primary-background': '#1a2a35',
  '--button-primary-background-hover': '#243848',
  '--button-primary-text': '#e0f0ff',

  // Accent — cyan/teal (military HUD)
  '--content-accent': '#00f0ff',
  '--input-border-focus': 'rgba(0, 240, 255, 0.5)',
  '--message-user-background': 'rgba(0, 240, 255, 0.08)',
  '--message-user-border': 'rgba(0, 240, 255, 0.2)',

  // HUD — military cyan instruments
  '--hud-accent': 'rgba(0, 240, 255, 0.8)',
  '--hud-accent-dim': 'rgba(0, 240, 255, 0.6)',
  '--hud-accent-border': 'rgba(0, 240, 255, 0.4)',
  '--hud-accent-glow': 'rgba(0, 240, 255, 0.25)',

  // Radius — rounded_rect: minimal rounding
  '--radius-sm': '2px',
  '--radius-md': '3px',
  '--radius-lg': '4px',
  '--radius-xl': '6px',

  // Meter hues — military cyan/green/amber/red
  '--meter-act': '#00f0ff',
  '--meter-que': '#00cc88',
  '--meter-spd': '#8888ff',
  '--meter-par': '#ffaa44',

  // Faculty hues — military palette
  '--faculty-focus': '#00f0ff',
  '--faculty-reason': '#ffaa44',
  '--faculty-recall': '#00cc88',
  '--faculty-act': '#ff6644',

  // Ring — cyan glow
  '--ring-speaking': '#00f0ff',
  '--ring-thinking': '#4488cc',
};

const CUDDLY_TOKENS: CssTokenMap = {
  // Typography — rounded sans-serif
  '--font-primary': "'Nunito', 'Quicksand', 'Varela Round', -apple-system, BlinkMacSystemFont, sans-serif",
  '--font-mono': "'Comic Mono', 'Courier New', monospace",

  // Spacing — generous_blob: breathing room everywhere
  '--spacing-xs': '8px',
  '--spacing-sm': '12px',
  '--spacing-md': '16px',
  '--spacing-lg': '24px',
  '--spacing-xl': '36px',

  // Border treatment — blob_shapes: soft rounded everything
  '--border-subtle': 'rgba(200, 180, 255, 0.2)',
  '--border-strong': 'rgba(180, 160, 240, 0.35)',
  '--border-accent': 'rgba(200, 170, 255, 0.5)',
  '--widget-border': '2px solid rgba(200, 180, 255, 0.3)',

  // Backgrounds — soft pastel gradient
  '--background-primary': 'linear-gradient(135deg, #f0e6ff 0%, #ffe6f0 50%, #e6f0ff 100%)',
  '--widget-surface-solid': '#faf5ff',
  '--widget-content-background': 'rgba(250, 245, 255, 0.9)',
  '--widget-header-background': 'linear-gradient(90deg, #e8d5f5, #f5d5e8)',
  '--sidebar-background': 'rgba(245, 238, 255, 0.97)',

  // Buttons — soft pastel gradient
  '--button-primary-background': 'linear-gradient(135deg, #c9a0ff, #ffa0d0)',
  '--button-primary-background-hover': 'linear-gradient(135deg, #dab5ff, #ffb5dd)',

  // Accent — soft purple/pink
  '--content-accent': '#c9a0ff',
  '--input-border-focus': 'rgba(200, 160, 255, 0.6)',
  '--message-user-background': 'rgba(200, 160, 255, 0.1)',
  '--message-user-border': 'rgba(200, 160, 255, 0.25)',

  // HUD — soft purple instruments (light theme)
  '--hud-accent': 'rgba(180, 140, 255, 0.9)',
  '--hud-accent-dim': 'rgba(180, 140, 255, 0.7)',
  '--hud-accent-border': 'rgba(200, 160, 255, 0.5)',
  '--hud-accent-glow': 'rgba(200, 160, 255, 0.3)',

  // Radius — generous rounding for blob feel
  '--radius-sm': '8px',
  '--radius-md': '14px',
  '--radius-lg': '20px',
  '--radius-xl': '28px',

  // Meter hues — pastel purples/pinks
  '--meter-act': '#c9a0ff',
  '--meter-que': '#ffa0d0',
  '--meter-spd': '#a0d0ff',
  '--meter-par': '#ffd0a0',

  // Faculty hues — soft pastels
  '--faculty-focus': '#c9a0ff',
  '--faculty-reason': '#ffd0a0',
  '--faculty-recall': '#a0ffa0',
  '--faculty-act': '#ffa0d0',

  // Ring — pastel purple/pink
  '--ring-speaking': '#c9a0ff',
  '--ring-thinking': '#ffa0d0',

  // Light theme text adjustments (overrides for readability)
  '--content-primary': '#2d1b4e',
  '--content-secondary': '#5a4673',
};

// ── the public map ─────────────────────────────────────────────────────────────

/** Maps each universe key to its CSS custom property override set. */
export const UNIVERSE_CSS_MAP: Record<UniverseKey, CssTokenMap> = {
  warcraft: WARCRAFT_TOKENS,
  crystal_ff: CRYSTAL_FF_TOKENS,
  crt: CRT_TOKENS,
  ares: ARES_TOKENS,
  cuddly: CUDDLY_TOKENS,
};

/** Apply the given universe's CSS overrides to `document.documentElement`. */
export function applyUniverseToRoot(key: UniverseKey): void {
  const tokens = UNIVERSE_CSS_MAP[key];
  if (!tokens) return;

  const root = document.documentElement;
  for (const [varName, value] of Object.entries(tokens)) {
    root.style.setProperty(varName, value);
  }
}

/** Clear all universe overrides and restore theme.css defaults. */
export function clearUniverseOverrides(): void {
  // We can't "unset" custom properties set via style.setProperty — we'd need to
  // remove them from the inline style. Instead, callers should re-render or
  // swap back to the base theme by applying an empty override set.
  const root = document.documentElement;
  const firstMap = UNIVERSE_CSS_MAP.warcraft; // known to exist
  for (const varName of Object.keys(firstMap)) {
    root.style.removeProperty(varName);
  }
}
