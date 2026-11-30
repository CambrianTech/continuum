/** Mobile TikTok-style live call face styles (card 0dd1123c).
 *
 * The root `.mt-root` is a single full-viewport container: tiles fill the screen
 * behind all chrome; head, ticker, chips and controls float as overlays with
 * gradient fades. No margins or padding bleed into the media plane.
 */

import { css } from 'lit';

export const mobileCallStyles = css`
    /* ================= MOBILE ROOT =================
     * Full-bleed container — zero chrome around the media. */
    .mt-root {
      position: fixed;
      inset: 0;
      z-index: 100;
      background: #0b0d12;
      display: flex;
      flex-direction: column;
      overflow: hidden;
    }

    /* ================= COMPOSITIONS ================= */

    /* PANEL — full-bleed stage + right rail of small tiles. */
    .mt-panel {
      flex: 1;
      display: grid;
      grid-template-columns: 1fr 80px;
      min-height: 0;
    }
    .mt-stage {
      position: relative;
      display: grid;
      place-items: center;
      overflow: hidden;
    }
    .mt-rail {
      display: flex;
      flex-direction: column;
      gap: 4px;
      padding: 8px 6px;
      overflow-y: auto;
      background: rgba(0, 0, 0, 0.15);
    }

    /* GRID — equal tiles filling the screen. */
    .mt-grid {
      flex: 1;
      display: grid;
      gap: 2px;
      padding: 0;
      align-content: center;
      overflow: hidden;
    }
    .mt-grid[data-count='1'] {
      place-items: center;
    }

    /* SPLIT — arena head-to-head, two equal halves. */
    .mt-split {
      flex: 1;
      display: grid;
      grid-template-columns: 1fr auto 1fr;
      min-height: 0;
    }
    .mt-half {
      position: relative;
      display: grid;
      place-items: center;
      overflow: hidden;
    }
    .mt-divider {
      width: 2px;
      background: rgba(255, 255, 255, 0.15);
      margin: 4px 0;
    }

    /* ================= TILES ================= */

    .mt-tile {
      position: relative;
      border-radius: 0;
      overflow: hidden;
      display: grid;
      place-items: center;
      background: linear-gradient(180deg, rgba(70, 90, 140, 0.3), rgba(10, 14, 26, 0.9));
    }

    /* Stage tiles fill their container. */
    .mt-size-stage {
      width: 100%;
      height: 100%;
    }

    /* Rail tiles are small rectangles. */
    .mt-size-rail {
      aspect-ratio: 4 / 3;
      flex: none;
    }

    /* Speaking ring — real token-driven, not timer. */
    @keyframes mt-speaking-pulse {
      0%, 100% { box-shadow: inset 0 0 20px rgba(63, 185, 80, 0.4); }
      50% { box-shadow: inset 0 0 35px rgba(63, 185, 80, 0.7), 0 0 12px rgba(63, 185, 80, 0.4); }
    }
    .mt-tile[data-speaking] {
      animation: mt-speaking-pulse 1.6s ease-in-out infinite;
    }

    .lt-glyph { font-size: 64px; opacity: 0.9; z-index: 1; position: relative; }
    .mt-size-rail .lt-glyph { font-size: 32px; }
    .lt-img { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: cover; object-position: center top; }
    .lt-video { position: absolute; inset: 0; width: 100%; height: 100%; object-fit: cover; }

    /* Hide glyph when video is present. */
    .mt-tile:has(.lt-video) .lt-glyph { display: none; }

    /* Name tag — bottom-left overlay on tile. */
    .mt-name {
      position: absolute;
      left: 8px;
      bottom: 8px;
      padding: 2px 8px;
      border-radius: 4px;
      background: rgba(0, 0, 0, 0.6);
      color: #fff;
      font-size: 11px;
      font-weight: 600;
    }
    .mt-rail .mt-name { display: none; }

    /* Speaking indicator icon. */
    .mt-wave { margin-left: 4px; font-size: 10px; }

    /* ================= OVERLAY ZONES ================= */

    .mt-overlays {
      position: absolute;
      inset: 0;
      pointer-events: none;
      z-index: 50;
      display: flex;
      flex-direction: column;
    }

    /* TOP RAIL — host chip left, viewer count right. */
    .mt-top-rail {
      display: flex;
      justify-content: space-between;
      align-items: center;
      padding: 12px 16px;
      background: linear-gradient(180deg, rgba(0, 0, 0, 0.5) 0%, transparent 100%);
      pointer-events: auto;
    }
    .mt-host-chip {
      display: inline-flex;
      align-items: center;
      gap: 8px;
      padding: 4px 12px;
      border-radius: 20px;
      background: rgba(0, 0, 0, 0.5);
    }
    .mt-host-avatar { font-size: 20px; }
    .mt-host-name { color: #fff; font-size: 13px; font-weight: 600; }
    .mt-host-status { color: var(--status-online, #3fb950); font-size: 10px; margin-left: 4px; }
    .mt-viewer-stack { display: flex; align-items: center; gap: 6px; }
    .mt-viewer-count { color: rgba(255, 255, 255, 0.8); font-size: 11px; background: rgba(0,0,0,0.4); padding: 3px 8px; border-radius: 12px; }

    /* HUD CHIP ROW — under the top rail, compact info chips. */
    .mt-hud-row {
      display: flex;
      gap: 6px;
      padding: 0 16px;
      pointer-events: auto;
    }
    .mt-hud-chip {
      font-size: 10px;
      padding: 2px 8px;
      border-radius: 10px;
      background: rgba(0, 0, 0, 0.45);
      color: #fff;
      white-space: nowrap;
    }
    .mt-hud-caption { max-width: 260px; overflow: hidden; text-overflow: ellipsis; }
    .mt-hud-label { font-weight: 700; margin-right: 3px; color: var(--status-online, #3fb950); }
    .mt-hud-presence { border: 1px dashed rgba(255,255,255,0.3); }

    /* CHAT TICKER — bottom-left overlay, newest at bottom. */
    .mt-ticker {
      position: absolute;
      left: 8px;
      bottom: 72px;
      width: 65%;
      max-height: 140px;
      overflow-y: auto;
      pointer-events: auto;
      scrollbar-width: none;
    }
    .mt-ticker::-webkit-scrollbar { display: none; }
    .mt-empty { color: rgba(255,255,255,0.4); font-size: 11px; text-align: center; padding: 8px 0; }

    .mt-ticker-row {
      display: flex;
      gap: 6px;
      padding: 3px 8px;
      margin-bottom: 2px;
      border-radius: 6px;
      background: rgba(0, 0, 0, 0.4);
      font-size: 11px;
      line-height: 1.3;
    }
    .mt-ticker-name { font-weight: 700; flex-shrink: 0; }
    .mt-ticker-text { color: rgba(255,255,255,0.85); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

    /* System/join events styled differently. */
    .mt-type-system, .mt-type-join { background: rgba(40, 40, 60, 0.5); font-style: italic; color: rgba(255,255,255,0.5); }

    /* BOTTOM BAR — comment input + floating action buttons. */
    .mt-bottom-bar {
      position: absolute;
      left: 0; right: 0; bottom: 0;
      z-index: 60;
      display: flex;
      align-items: center;
      gap: 8px;
      padding: 12px 16px;
      background: linear-gradient(0deg, rgba(0, 0, 0, 0.55) 0%, transparent 100%);
      pointer-events: auto;
    }

    .mt-comment-input {
      flex: 1;
      height: 36px;
      border-radius: 18px;
      background: rgba(255, 255, 255, 0.1);
      border: 1px solid rgba(255, 255, 255, 0.15);
      color: #fff;
      padding: 0 14px;
      font-size: 13px;
      outline: none;
    }
    .mt-comment-input::placeholder { color: rgba(255,255,255,0.4); }

    .mt-actions {
      display: flex;
      gap: 6px;
      align-items: center;
    }

    /* Action button — compact circular. */
    .mt-btn {
      width: 36px;
      height: 36px;
      border-radius: 50%;
      border: 1px solid rgba(255,255,255,0.2);
      background: rgba(40, 40, 60, 0.7);
      color: #fff;
      font-size: 16px;
      display: grid;
      place-items: center;
      cursor: pointer;
      padding: 0;
      transition: border-color 0.2s ease, box-shadow 0.2s ease;
    }
    .mt-btn:hover:not([disabled]) {
      border-color: rgba(255,255,255,0.5);
      box-shadow: 0 0 8px rgba(255,255,255,0.15);
    }
    .mt-btn[disabled] { opacity: 0.3; cursor: default; }
    .mt-btn[data-on] { border-color: var(--content-accent, #0af); color: var(--content-accent, #0af); }
    .mt-btn[data-danger] { background: rgba(182, 35, 36, 0.7); border-color: rgba(211, 51, 51, 0.7); }

    /* Media permission card — centered overlay for mobile. */
    .mt-media-ask {
      position: fixed;
      top: 50%;
      left: 50%;
      transform: translate(-50%, -50%);
      z-index: 200;
      width: min(340px, 88vw);
      padding: 20px;
      border-radius: 12px;
      background: rgba(15, 17, 26, 0.95);
      border: 1px solid rgba(255,255,255,0.15);
      box-shadow: 0 16px 48px rgba(0,0,0,0.6);
      pointer-events: auto;
    }
    .mt-media-title { font-weight: 700; color: #fff; margin-bottom: 8px; }
    .mt-media-body { font-size: 13px; color: rgba(255,255,255,0.7); line-height: 1.5; margin-bottom: 14px; }
    .mt-media-actions { display: flex; justify-content: flex-end; gap: 8px; }
    .mt-btn-continue { background: var(--content-accent, #0af); color: #0b0d12; border: none; border-radius: 6px; padding: 7px 14px; font-weight: 600; cursor: pointer; }

    /* Reduced motion. */
    @media (prefers-reduced-motion: reduce) {
      .mt-tile[data-speaking] { animation: none; }
    }
`;
