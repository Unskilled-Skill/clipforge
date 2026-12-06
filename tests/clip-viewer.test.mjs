import test from 'node:test';
import assert from 'node:assert/strict';
import { MAX_ZOOM, clampView, frameStep, nextSpeed, viewerKey, zoomAt } from '../src/clip-viewer.ts';

const box = { w: 1000, h: 500 };
const home = { zoom: 1, x: 0, y: 0 };

test('zooming keeps the point under the cursor fixed', () => {
  const v = zoomAt(home, 2, 250, 100, box);
  assert.equal(v.zoom, 2);
  // Content point under the cursor before: (250,100). After: (250 - x) / 2 must still be 250.
  assert.equal((250 - v.x) / v.zoom, 250);
  assert.equal((100 - v.y) / v.zoom, 100);
});

test('zoom is clamped to 1..MAX_ZOOM and zooming back out recentres', () => {
  assert.equal(zoomAt(home, 0.5, 10, 10, box).zoom, 1);
  assert.deepEqual(zoomAt({ zoom: 2, x: -300, y: -200 }, 0.25, 0, 0, box), home);
  assert.equal(zoomAt({ zoom: MAX_ZOOM, x: 0, y: 0 }, 2, 0, 0, box).zoom, MAX_ZOOM);
});

test('pan never shows past the video edge', () => {
  assert.deepEqual(clampView({ zoom: 2, x: 50, y: 50 }, box), { zoom: 2, x: 0, y: 0 });
  assert.deepEqual(clampView({ zoom: 2, x: -5000, y: -5000 }, box), { zoom: 2, x: -1000, y: -500 });
});

test('speed steps through the preset ladder and stops at the ends', () => {
  assert.equal(nextSpeed(1, 1), 1.25);
  assert.equal(nextSpeed(1, -1), 0.75);
  assert.equal(nextSpeed(0.25, -1), 0.25);
  assert.equal(nextSpeed(4, 1), 4);
  // An off-ladder speed snaps to the next rung in that direction.
  assert.equal(nextSpeed(1.1, 1), 1.25);
  assert.equal(nextSpeed(1.1, -1), 1);
});

test('frame step moves one frame and stays inside the clip', () => {
  assert.equal(frameStep(1, 1, 10, 60), 1 + 1 / 60);
  assert.equal(frameStep(0, -1, 10, 60), 0);
  assert.equal(frameStep(10, 1, 10, 60), 10);
});

test('keys map to mpv-style actions', () => {
  assert.equal(viewerKey('f'), 'fullscreen');
  assert.equal(viewerKey(' '), 'play');
  assert.equal(viewerKey('.'), 'frame+');
  assert.equal(viewerKey(','), 'frame-');
  assert.equal(viewerKey(']'), 'speed+');
  assert.equal(viewerKey('['), 'speed-');
  assert.equal(viewerKey('ArrowRight'), 'seek+');
  assert.equal(viewerKey('0'), 'reset');
  assert.equal(viewerKey('q'), null);
});
