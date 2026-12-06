import {it,expect} from 'vitest';
import {preferCodecs,allowHevc} from './media-policy';
const caps=['video/VP8','video/H264','video/H265','video/rtx'].map(mimeType=>({mimeType}));
it('preserves fallback and auxiliary codecs while preferring HEVC',()=>{expect(preferCodecs(caps,true)).toEqual([caps[2],caps[0],caps[1],caps[3]]);expect(caps[0].mimeType).toBe('video/VP8');});
it('retry explicitly removes HEVC',()=>expect(preferCodecs(caps,false)).toEqual([caps[1],caps[0],caps[3]]));
it('only tries HEVC on a first attempt with both local capability lists',()=>{expect(allowHevc(0,true,caps,caps)).toBe(true);expect(allowHevc(1,true,caps,caps)).toBe(false);expect(allowHevc(0,false,caps,caps)).toBe(false);expect(allowHevc(0,true,caps,[])).toBe(false);});
