/** Periodic `getStats()` digest for the stats overlay. */
export interface StatsDigest {
  width?: number;
  height?: number;
  fps?: number;
  kbps?: number;
  packetsLost?: number;
  lossPct?: number;
  nacks?: number;
  plis?: number;
  firs?: number;
  freezes?: number;
  framesDropped?: number;
  framesDecoded?: number;
  jitterBufferMs?: number;
  decodeMs?: number;
  processingMs?: number;
  codec?: string;
  decoder?: string;
  rttMs?: number;
  localCandidate?: string;
  remoteCandidate?: string;
  audioKbps?: number;
  audioJitterBufferMs?: number;
}

// getStats() entries are loosely typed dictionaries.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
type AnyStats = Record<string, any>;

const candidateLabel = (c: AnyStats): string =>
  `${c.address ?? c.ip ?? '?'}:${c.port} (${c.candidateType})`;

export class StatsSampler {
  private prev = new Map<string, AnyStats>();

  async sample(pc: RTCPeerConnection): Promise<StatsDigest> {
    const report = await pc.getStats();
    const byId = new Map<string, AnyStats>();
    report.forEach((s: AnyStats) => byId.set(s.id, s));
    const d: StatsDigest = {};

    report.forEach((s: AnyStats) => {
      if (s.type === 'inbound-rtp' && s.kind === 'video') {
        const p = this.prev.get(s.id);
        d.width = s.frameWidth;
        d.height = s.frameHeight;
        d.framesDecoded = s.framesDecoded;
        d.packetsLost = s.packetsLost;
        d.nacks = s.nackCount;
        d.plis = s.pliCount;
        d.firs = s.firCount;
        d.freezes = s.freezeCount;
        d.framesDropped = s.framesDropped;
        d.decoder = s.decoderImplementation;
        const codec = s.codecId ? byId.get(s.codecId) : undefined;
        if (codec) d.codec = `${codec.mimeType} ${codec.sdpFmtpLine ?? ''}`.trim();
        if (p) {
          const dt = (s.timestamp - p.timestamp) / 1000;
          if (dt > 0) {
            d.fps = (s.framesDecoded - p.framesDecoded) / dt;
            d.kbps = ((s.bytesReceived - p.bytesReceived) * 8) / dt / 1000;
            const recv = s.packetsReceived - p.packetsReceived;
            const lost = s.packetsLost - p.packetsLost;
            d.lossPct = recv + lost > 0 ? (100 * lost) / (recv + lost) : 0;
          }
          const emitted = (s.jitterBufferEmittedCount ?? 0) - (p.jitterBufferEmittedCount ?? 0);
          if (emitted > 0) d.jitterBufferMs = (1000 * (s.jitterBufferDelay - p.jitterBufferDelay)) / emitted;
          const decoded = s.framesDecoded - p.framesDecoded;
          if (decoded > 0) {
            d.decodeMs = (1000 * (s.totalDecodeTime - p.totalDecodeTime)) / decoded;
            if (s.totalProcessingDelay !== undefined && p.totalProcessingDelay !== undefined)
              d.processingMs = (1000 * (s.totalProcessingDelay - p.totalProcessingDelay)) / decoded;
          }
        }
        this.prev.set(s.id, s);
      } else if (s.type === 'inbound-rtp' && s.kind === 'audio') {
        const p = this.prev.get(s.id);
        if (p) {
          const dt = (s.timestamp - p.timestamp) / 1000;
          if (dt > 0) d.audioKbps = ((s.bytesReceived - p.bytesReceived) * 8) / dt / 1000;
          const emitted = (s.jitterBufferEmittedCount ?? 0) - (p.jitterBufferEmittedCount ?? 0);
          if (emitted > 0)
            d.audioJitterBufferMs = (1000 * (s.jitterBufferDelay - p.jitterBufferDelay)) / emitted;
        }
        this.prev.set(s.id, s);
      } else if (s.type === 'transport' && s.selectedCandidatePairId) {
        const pair = byId.get(s.selectedCandidatePairId);
        if (pair) {
          if (pair.currentRoundTripTime !== undefined) d.rttMs = pair.currentRoundTripTime * 1000;
          const l = byId.get(pair.localCandidateId);
          const r = byId.get(pair.remoteCandidateId);
          if (l) d.localCandidate = candidateLabel(l);
          if (r) d.remoteCandidate = candidateLabel(r);
        }
      }
    });
    return d;
  }

  reset(): void {
    this.prev.clear();
  }
}
