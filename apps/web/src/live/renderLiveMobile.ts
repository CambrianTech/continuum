/**
 * `renderLiveMobile` — TikTok-native mobile renderer for a room's LIVE call face.
 *
 * Reuses the same `LiveContentBody` data but recomposes it into TikTok's five-zone
 * layout:
 *   (1) FULL-BLEED media — zero chrome around tiles; they fill the screen.
 *   (2) TOP RAIL overlay — host chip (avatar+name) left, viewer stack + count right,
 *       close button; our `live-head` becomes this rail with gradient fade.
 *   (3) HUD CHIP ROW under the top rail — ranking/league/goal meters / event cards;
 *       maps to our vitals and activity chips (caption line + controls badge).
 *   (4) BOTTOM-LEFT CHAT TICKER overlay — newest-at-bottom rows with avatar,
 *       level/badge chips, colored names; JOIN/SYSTEM events inline as ticker rows.
 *       Replaces the caption strip when there are messages, otherwise shows the
 *       live caption line.
 *   (5) BOTTOM BAR — comment input + gift/share/effects floating buttons; our controls
 *       bar repositioned here with a compact layout.
 *
 * Compositions: PANEL when someone is speaking/pinned (full-bleed speaker + right rail),
 * GRID otherwise (equal tiles). SPLIT = 50/50 versus mode, rendered as two equal
 * columns of the stage with a thin divider.
 */

import { html, nothing, type TemplateResult } from 'lit';
import { repeat } from 'lit/directives/repeat.js';
import type { LiveContentBody, LiveParticipantVM } from '@continuum/patterns';
import {
  fireLiveCameraToggle,
  fireLiveCaptionsToggle,
  fireLiveFaceToggle,
  fireLiveMediaAsk,
  fireLiveMicToggle,
} from '../render/parts';

// ---------------------------------------------------------------------------
// Data helpers
// ---------------------------------------------------------------------------

/** Determine which composition to render. */
function compositionMode(body: LiveContentBody): 'panel' | 'grid' | 'split' {
  if (body.pinnedId !== undefined) return 'panel';
  const speaking = body.participants.find((p) => p.speaking);
  // SPLIT mode when exactly two participants and one is speaking — arena style.
  if (body.participants.length === 2 && speaking) return 'split';
  return 'grid';
}

/** The focused tile for panel/split modes; undefined for grid. */
function focusTile(body: LiveContentBody): LiveParticipantVM | undefined {
  if (body.pinnedId !== undefined) {
    return body.participants.find((p) => p.id === body.pinnedId);
  }
  const speaking = body.participants.find((p) => p.speaking);
  if (speaking && body.participants.length > 1) return speaking;
  return undefined;
}

/** Participants excluding the focused tile. */
function railTiles(body: LiveContentBody, focus?: LiveParticipantVM): LiveParticipantVM[] {
  if (!focus) return [];
  return body.participants.filter((p) => p.id !== focus.id);
}

// ---------------------------------------------------------------------------
// Tile rendering — shared between desktop and mobile renderers.
// ---------------------------------------------------------------------------

function tileGlyph(kind: string): string {
  if (kind === 'human') return '\u{1F9D1}';
  if (kind === 'system') return '\u2699\uFE0F';
  return '\uD83E\uDD16';
}

/** One participant tile — avatar face, presence dot, name tag, speaking ring. */
function mobileTile(p: LiveParticipantVM, size: 'stage' | 'rail' = 'stage'): TemplateResult {
  const hide = (e: Event): void => {
    (e.currentTarget as HTMLElement).remove();
  };

  return html`<div class="mt-tile mt-size-${size}" data-speaking=${p.speaking ? '' : nothing}>
    <span class="lt-glyph">${tileGlyph(p.kind)}</span>
    ${p.avatarUrl
      ? html`<img class="lt-img" src=${p.avatarUrl} alt="" @error=${hide} />`
      : nothing}
    ${p.lkVideo
      ? html`<video class="lt-video" data-lk-video=${p.id} autoplay playsinline muted disablepictureinpicture></video>`
      : p.hasVideo
        ? html`<canvas class="lt-video" data-sender=${p.id}></canvas>`
        : nothing}
    <span class="mt-name">${p.name}</span>
    ${p.speaking
      ? html`<span class="mt-wave">���</span>`
      : nothing}
  </div>`;
}

// ---------------------------------------------------------------------------
// Top rail overlay (host chip + viewer stack)
// ---------------------------------------------------------------------------

function topRail(body: LiveContentBody): TemplateResult {
  const focus = focusTile(body);
  const host = focus ?? body.participants[0];
  const viewers = body.participants.length;

  return html`<div class="mt-top-rail">
    <div class="mt-host-chip">
      <span class="mt-host-avatar">${host ? tileGlyph(host.kind) : '���️'}</span>
      <span class="mt-host-name">${host?.name ?? body.roomName}</span>
      ${body.caption
        ? html`<span class="mt-host-status">speaking</span>`
        : nothing}
    </div>
    <div class="mt-viewer-stack">
      <span class="mt-viewer-count">${viewers} watching</span>
    </div>
  </div>`;
}

// ---------------------------------------------------------------------------
// HUD chip row (rankings / goals / event cards — our vitals)
// ---------------------------------------------------------------------------

function hudChips(body: LiveContentBody): TemplateResult {
  const chips: TemplateResult[] = [];

  // Caption line as a live activity chip.
  if (body.caption) {
    chips.push(html`<span class="mt-hud-chip mt-hud-caption">
      <span class="mt-hud-label">${body.caption.speakerName}:</span>
      ${truncate(body.caption.text, 40)}
    </span>`);
  }

  // Avatar presence indicator.
  if (!body.mediaPlaneLive) {
    chips.push(html`<span class="mt-hud-chip mt-hud-presence">avatar</span>`);
  }

  return html`<div class="mt-hud-row">${chips}</div>`;
}

function truncate(s: string, max: number): string {
  if (s.length <= max) return s;
  return s.slice(0, max - 1) + '…';
}

// ---------------------------------------------------------------------------
// Chat ticker overlay — newest at bottom, system events inline.
// ---------------------------------------------------------------------------

interface TickerEntry {
  type: 'message' | 'system' | 'join' | 'caption';
  text: string;
  name?: string;
  kind?: string;
}

/** Build the chat ticker from caption and participant data. */
function buildTicker(body: LiveContentBody): TickerEntry[] {
  const entries: TickerEntry[] = [];

  // Caption line as a message entry (the most recent "chat" item).
  if (body.caption) {
    entries.push({
      type: 'caption',
      text: body.caption.text,
      name: body.caption.speakerName,
      kind: body.participants.find((p) => p.name === body.caption?.speakerName)?.kind,
    });
  }

  // Join events for participants.
  if (body.participants.length > 0 && entries.length < 10) {
    const last = body.participants[body.participants.length - 1];
    if (!entries.some((e) => e.name === last.name)) {
      entries.push({ type: 'join', text: `${last.name} joined`, kind: last.kind });
    }
  }

  return entries;
}

function chatTicker(body: LiveContentBody): TemplateResult {
  const entries = buildTicker(body);
  if (entries.length === 0) return html`<div class="mt-ticker mt-empty">no messages yet</div>`;

  return html`<div class="mt-ticker" role=log aria-label="chat ticker">
    ${repeat(entries, (e) => e.type + '-' + e.text + '-' + e.name, (entry) => {
      const color = entry.kind === 'human' ? '#3fb950' : entry.kind === 'system' ? '#8b949e' : '#58a6ff';
      return html`<div class="mt-ticker-row mt-type-${entry.type}">
        ${entry.name
          ? html`<span class="mt-ticker-name" style="color:${color}">${entry.name}</span>`
          : nothing}
        <span class="mt-ticker-text">${entry.text}</span>
      </div>`;
    })}
  </div>`;
}

// ---------------------------------------------------------------------------
// Bottom bar — comment input + floating action buttons.
// ---------------------------------------------------------------------------

function bottomBar(body: LiveContentBody): TemplateResult {
  const cc = body.controls;

  return html`<div class="mt-bottom-bar">
    <div class="mt-comment-input" placeholder="Reply…"></div>
    <div class="mt-actions">
      ${controlBtn({ glyph: '��', label: 'comment', enabled: true })}
      ${controlBtn({ glyph: '���', label: 'gift', enabled: false, title: 'coming soon' })}
      ${cc.micAvailable
        ? controlBtn({ glyph: '���', label: 'mic', enabled: true, on: cc.micOn, onClick: (e) => fireLiveMicToggle(e) })
        : nothing}
      ${controlBtn({ glyph: '���', label: 'leave', enabled: true, danger: true, onClick: (e) => fireLiveFaceToggle(e, false) })}
    </div>
  </div>`;
}

// Compact control button for bottom bar.
function controlBtn(opts: {
  readonly glyph: string;
  readonly label: string;
  readonly enabled: boolean;
  readonly on?: boolean;
  readonly danger?: boolean;
  readonly title?: string;
  readonly onClick?: (e: Event) => void;
}): TemplateResult {
  return html`<button class="mt-btn" data-on=${opts.on ? '' : nothing}
    data-danger=${opts.danger ? '' : nothing}
    ?disabled=${!opts.enabled}
    title=${opts.title ?? opts.label}
    @click=${opts.enabled && opts.onClick ? opts.onClick : nothing}>${opts.glyph}</button>`;
}

// ---------------------------------------------------------------------------
// Composition renderers — full-bleed media with overlays.
// ---------------------------------------------------------------------------

function panelComposition(body: LiveContentBody): TemplateResult {
  const focus = focusTile(body);
  if (!focus) return gridComposition(body);
  const rail = railTiles(body, focus);

  return html`<div class="mt-panel" data-composition="panel">
    <div class="mt-stage">${mobileTile(focus, 'stage')}</div>
    ${rail.length > 0
      ? html`<div class="mt-rail">${repeat(rail, (p) => p.id, (p) => mobileTile(p, 'rail'))}</div>`
      : nothing}
  </div>`;
}

function gridComposition(body: LiveContentBody): TemplateResult {
  return html`<div class="mt-grid" data-composition="grid" data-count=${body.participants.length}>
    ${repeat(body.participants, (p) => p.id, (p) => mobileTile(p))}
  </div>`;
}

function splitComposition(body: LiveContentBody): TemplateResult {
  // Arena head-to-head: two equal halves.
  const [a, b] = body.participants.slice(0, 2);
  if (!a || !b) return gridComposition(body);
  return html`<div class="mt-split" data-composition="split">
    <div class="mt-half">${mobileTile(a, 'stage')}</div>
    <div class="mt-divider"></div>
    <div class="mt-half">${mobileTile(b, 'stage')}</div>
  </div>`;
}

// ---------------------------------------------------------------------------
// Main render function — TikTok-native mobile layout.
// ---------------------------------------------------------------------------

export function renderLiveMobile(body: LiveContentBody): TemplateResult {
  const mode = compositionMode(body);
  const mediaAsk = body.mediaAsk !== undefined ? mediaAskCard(body.mediaAsk) : nothing;
  const composition = mode === 'split'
    ? splitComposition(body)
    : mode === 'panel'
      ? panelComposition(body)
      : gridComposition(body);

  return html`<div class="mt-root" data-mode=${mode}>
    ${mediaAsk}
    ${composition}
    <div class="mt-overlays">
      ${topRail(body)}
      ${hudChips(body)}
      ${chatTicker(body)}
    </div>
    ${bottomBar(body)}
  </div>`;
}

// ---------------------------------------------------------------------------
// Media permission card — same as desktop, positioned for mobile overlay.
// ---------------------------------------------------------------------------

const mediaAskCard = (ask: NonNullable<LiveContentBody['mediaAsk']>): TemplateResult => {
  const what = ask.kind === 'camera' ? 'camera' : 'microphone';
  return html`<div class="mt-media-ask" role="dialog" aria-label="${what} permission">
    ${ask.denied
      ? html`<div class="mt-media-title">${what} access blocked</div>
          <div class="mt-media-body">Browser remembered an earlier "no". Click the padlock in the address bar → Site settings → allow.</div>`
      : html`<div class="mt-media-title">Use your ${what}?</div>
          <div class="mt-media-body">Citizens ${ask.kind === 'camera' ? 'see you' : 'hear you'}. Your video stays on this grid — never recorded.</div>
          <div class="mt-media-actions">
            <button class="mt-btn-continue" @click=${(e) => fireLiveMediaAsk(e, 'dismiss')}>OK</button>
          </div>`}
  </div>`;
};

// ---------------------------------------------------------------------------
// Audio sinks — hidden autoplaying tracks for other participants' audio.
// ---------------------------------------------------------------------------

function audioSinks(body: LiveContentBody): TemplateResult[] {
  return (body.lkAudioSenders ?? []).map((id) => html`<audio data-lk-audio=${id} autoplay></audio>`);
}
