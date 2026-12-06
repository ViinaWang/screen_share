/** Pick codec order per peer. Never remove the browser's compatibility codecs or their auxiliaries. */
export function preferCodecs<T extends {mimeType:string}>(caps:readonly T[], hevc:boolean):T[] {
  const want=hevc?'video/h265':'video/h264';
  return [...caps.filter(c=>c.mimeType.toLowerCase()===want),...caps.filter(c=>c.mimeType.toLowerCase()!==want && (hevc || c.mimeType.toLowerCase()!=='video/h265'))];
}
export function allowHevc(retry:number,enabled:boolean,send:readonly {mimeType:string}[],receive:readonly {mimeType:string}[]):boolean {
  return enabled && retry===0 && [send,receive].every(list=>list.some(c=>c.mimeType.toLowerCase()==='video/h265'));
}
