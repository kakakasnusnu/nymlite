import { useCallback, useEffect, useRef, useState } from 'react';
import {
  FULL_VIEW,
  clampView,
  panViewBy,
  viewForPoints,
  zoomViewAt,
  type MapPx,
  type MapView,
} from './map';

const ANIMATION_MS = 240;

function easeOutCubic(t: number): number {
  return 1 - Math.pow(1 - t, 3);
}

function reducedMotion(): boolean {
  return (
    typeof window !== 'undefined' &&
    window.matchMedia?.('(prefers-reduced-motion: reduce)').matches === true
  );
}

function sameView(a: MapView, b: MapView): boolean {
  return (
    Math.abs(a.x - b.x) < 0.01 &&
    Math.abs(a.y - b.y) < 0.01 &&
    Math.abs(a.width - b.width) < 0.01
  );
}

/**
 * Pan/zoom state for an SVG map cropped with `MapView`. All mutators read the
 * latest view from a ref, so pointer and wheel handlers never work from stale
 * props. Programmatic changes can be animated; wheel/drag stay immediate.
 */
export function useMapViewport(initial: MapView = FULL_VIEW) {
  const [view, setViewState] = useState<MapView>(() => clampView(initial));
  const viewRef = useRef(view);
  const rafRef = useRef<number | null>(null);

  const commit = useCallback((next: MapView) => {
    const clamped = clampView(next);
    viewRef.current = clamped;
    setViewState(clamped);
  }, []);

  const stop = useCallback(() => {
    if (rafRef.current !== null) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
  }, []);

  const animateTo = useCallback(
    (target: MapView, duration = ANIMATION_MS) => {
      stop();
      const to = clampView(target);
      const from = viewRef.current;
      if (duration <= 0 || reducedMotion() || sameView(from, to)) {
        commit(to);
        return;
      }
      const started = performance.now();
      const step = (now: number) => {
        const t = Math.min(1, (now - started) / duration);
        const k = easeOutCubic(t);
        commit({
          x: from.x + (to.x - from.x) * k,
          y: from.y + (to.y - from.y) * k,
          width: from.width + (to.width - from.width) * k,
          height: from.height + (to.height - from.height) * k,
        });
        if (t < 1) {
          rafRef.current = requestAnimationFrame(step);
        } else {
          rafRef.current = null;
          commit(to);
        }
      };
      rafRef.current = requestAnimationFrame(step);
    },
    [commit, stop],
  );

  const setView = useCallback(
    (next: MapView) => {
      stop();
      commit(next);
    },
    [commit, stop],
  );

  const zoomAt = useCallback(
    (factor: number, fx = 0.5, fy = 0.5, animate = false) => {
      const target = zoomViewAt(viewRef.current, factor, fx, fy);
      if (animate) {
        animateTo(target);
      } else {
        stop();
        commit(target);
      }
    },
    [animateTo, commit, stop],
  );

  const zoomBy = useCallback(
    (factor: number, animate = true) => zoomAt(factor, 0.5, 0.5, animate),
    [zoomAt],
  );

  /** Pan by a fraction of the current viewport (screen pixel delta / size). */
  const panByFraction = useCallback(
    (fx: number, fy: number) => {
      stop();
      const current = viewRef.current;
      commit(
        panViewBy(current, fx * current.width, fy * current.height),
      );
    },
    [commit, stop],
  );

  const fitWorld = useCallback(
    (animate = true) => {
      if (animate) animateTo(FULL_VIEW);
      else setView(FULL_VIEW);
    },
    [animateTo, setView],
  );

  const fitPoints = useCallback(
    (points: MapPx[], animate = true) => {
      const target = viewForPoints(points);
      if (animate) animateTo(target);
      else setView(target);
    },
    [animateTo, setView],
  );

  useEffect(() => stop, [stop]);

  return {
    view,
    getView: useCallback(() => viewRef.current, []),
    setView,
    animateTo,
    zoomAt,
    zoomBy,
    panByFraction,
    fitWorld,
    fitPoints,
  };
}
