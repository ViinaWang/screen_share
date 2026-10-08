/** Exponential backoff with jitter: 0.5 s, 1 s, 2 s … capped at `max`. */
export class Backoff {
  private attempt = 0;
  constructor(
    private readonly base = 500,
    private readonly max = 8000,
    private readonly random: () => number = Math.random,
  ) {}

  get attempts(): number {
    return this.attempt;
  }

  next(): number {
    const exp = Math.min(this.max, this.base * 2 ** this.attempt);
    this.attempt++;
    // ±20 % jitter so several viewers don't reconnect in lockstep.
    return Math.round(exp * (0.8 + 0.4 * this.random()));
  }

  reset(): void {
    this.attempt = 0;
  }
}
