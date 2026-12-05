import test from 'node:test';
import assert from 'node:assert/strict';
import { withoutOverlaps, keepTrack } from '../src/audio-tracks.ts';
const roles=['mix','game','voice','desktop','mic'];
test('reopening an explicitly silent export does not re-enable private audio',()=>{
 assert.deepEqual([...withoutOverlaps(new Set(),roles)],[]);
});
test('specific track selection drops overlapping mix and desktop but preserves mic',()=>{
 assert.deepEqual([...withoutOverlaps(new Set([0,1,3,4]),roles)],[1,4]);
 assert.deepEqual([...keepTrack(new Set([0]),1,roles)],[1]);
});
import { mixStreams, setHeard } from '../src/audio-tracks.ts';
const rec=['mix','game','voice','mic'];
test('match mix maps roles to streams with gains and drops a doubled mix',()=>{
 const m=mixStreams({heard:['mix','game','voice'],gain:{voice:0.3,game:2}},rec);
 assert.deepEqual([...m.keep],[1,2]);
 assert.deepEqual(m.gain,{0:1,1:1,2:0.3,3:1});
});
test('match mix falls back to the mix when no heard role exists here',()=>{
 assert.deepEqual([...mixStreams({heard:['desktop'],gain:{}},rec).keep],[0]);
 assert.deepEqual([...mixStreams({heard:[],gain:{}},rec).keep],[]);
});
test('hearing a separate track mutes the mix; hearing the mix mutes the rest',()=>{
 const a=setHeard({heard:['mix'],gain:{}},2,true,rec);
 assert.deepEqual(a.heard,['voice']);
 const b=setHeard({heard:['game','voice','mic'],gain:{voice:0.5}},0,true,rec);
 assert.deepEqual(b,{heard:['mix'],gain:{voice:0.5}});
 assert.deepEqual(setHeard(b,0,false,rec).heard,[]);
});
