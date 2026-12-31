/**
 * Universe definitions — neutral look/lore contracts that targets map to styling.
 *
 * Each universe defines STRUCTURE not just color: border treatments, typography,
 * spacing, and shape grammar. The same token vocabulary maps across modalities
 * (web/Lit → CSS custom properties, mobile/Flutter → native widgets, terminal/ANSI → box-drawing).
 *
 * The five universes from Joel 2026-07-24:
 *   - `warcraft`   — ornate corners and bevels (dark fantasy)
 *   - `crystal_ff` — window frames with gradient borders (crystalline, FF-style)
 *   - `crt`        — bezels + flicker (retro terminal)
 *   - `ares`       — light-trail edges (clean, military-grade)
 *   - `cuddly`     — blob shapes (soft, approachable)
 */

// ── the set of known universe keys ───────────────────────────────────────────────

export const KNOWN_UNIVERSES = [
  'warcraft',
  'crystal_ff',
  'crt',
  'ares',
  'cuddly',
] as const;

/** A valid universe key. Targets MAY extend this set for custom themes, but the
 *  five above are the canonical set that every target MUST support. */
export type UniverseKey = typeof KNOWN_UNIVERSES[number];

// ── structural characteristics (not just color) ──────────────────────────────────

/** Border treatment applied to panels/containers in this universe. */
export type BorderTreatment =
  | 'ornate_corners'     // Warcraft: ornate corners, bevels
  | 'gradient_frames'    // Crystal FF: window frames with gradient borders
  | 'bezel_flicker'      // CRT: thick bezels, subtle flicker animation
  | 'light_trail_edges'  // Ares: thin edges with light-trail glow
  | 'blob_shapes';       // Cuddly: soft blob shapes

/** Typography style for headings and body text in this universe. */
export type TypographyStyle =
  | 'serif_heavy'        // Warcraft: heavy serif, embossed feel
  | 'sans_crystalline'   // Crystal FF: clean sans-serif with sharp angles
  | 'mono_pixelated'     // CRT: pixelated monospace
  | 'mono_clean'         // Ares: clean monospace, high contrast
  | 'rounded_sans';      // Cuddly: rounded sans-serif

/** Spacing density for widgets and panels. */
export type SpacingDensity =
  | 'dense_ornate'       // Warcraft: tight spacing with ornamental gaps
  | 'spaced_grids'       // Crystal FF: grid-aligned, generous padding
  | 'compact_terminal'   // CRT: compact, terminal-style line height
  | 'minimal_ares'       // Ares: minimal whitespace, functional
  | 'generous_blob';     // Cuddly: generous spacing, breathing room

/** Shape grammar applied to buttons, inputs, cards. */
export type ShapeGrammar =
  | 'sharp_beveled'      // Warcraft: sharp corners with bevels
  | 'angled_frames'      // Crystal FF: angled cuts, hexagonal hints
  | 'rounded_rect';      // CRT/Cuddly/Ares: all rounded rectangles (Cuddly more so)

// ── universe definition record ───────────────────────────────────────────────────

export interface UniverseDefinition {
  /** Human-readable name for display in settings/help. */
  readonly displayName: string;
  /** Border treatment — structural, not cosmetic. */
  readonly borderTreatment: BorderTreatment;
  /** Typography style for headings and body. */
  readonly typographyStyle: TypographyStyle;
  /** Spacing density within widgets. */
  readonly spacingDensity: SpacingDensity;
  /** Shape grammar applied to interactive elements. */
  readonly shapeGrammar: ShapeGrammar;
}

// ── the five canonical universes ─────────────────────────────────────────────────

export const UNIVERSE_DEFS: Record<UniverseKey, UniverseDefinition> = {
  warcraft: {
    displayName: 'Warcraft',
    borderTreatment: 'ornate_corners',
    typographyStyle: 'serif_heavy',
    spacingDensity: 'dense_ornate',
    shapeGrammar: 'sharp_beveled',
  },

  crystal_ff: {
    displayName: 'Crystal FF',
    borderTreatment: 'gradient_frames',
    typographyStyle: 'sans_crystalline',
    spacingDensity: 'spaced_grids',
    shapeGrammar: 'angled_frames',
  },

  crt: {
    displayName: 'CRT',
    borderTreatment: 'bezel_flicker',
    typographyStyle: 'mono_pixelated',
    spacingDensity: 'compact_terminal',
    shapeGrammar: 'rounded_rect',
  },

  ares: {
    displayName: 'Ares',
    borderTreatment: 'light_trail_edges',
    typographyStyle: 'mono_clean',
    spacingDensity: 'minimal_ares',
    shapeGrammar: 'rounded_rect',
  },

  cuddly: {
    displayName: 'Cuddly',
    borderTreatment: 'blob_shapes',
    typographyStyle: 'rounded_sans',
    spacingDensity: 'generous_blob',
    shapeGrammar: 'rounded_rect',
  },
};

// ── validation helpers ───────────────────────────────────────────────────────────

/** Check whether a universe key is known to the canonical set. */
export function isKnownUniverse(key: string): key is UniverseKey {
  return KNOWN_UNIVERSES.includes(key as UniverseKey);
}

/** Get the definition for a known universe key; throws for unknown keys. */
export function getUniverseDef(key: string): UniverseDefinition {
  if (!isKnownUniverse(key)) {
    throw new Error(
      `unknown universe "${key}" — expected one of ${KNOWN_UNIVERSES.join(', ')}`,
    );
  }
  return UNIVERSE_DEFS[key];
}

/** Resolve a potentially-undefined universe key to its definition, or undefined if missing. */
export function resolveUniverseDef(key: string | undefined): UniverseDefinition | undefined {
  if (!key) return undefined;
  try {
    return getUniverseDef(key);
  } catch {
    return undefined;
  }
}
