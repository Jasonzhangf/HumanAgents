export class ResourceScope {
  private readonly controller = new AbortController();
  private readonly cleanups: Array<() => Promise<void> | void> = [];
  private disposed = false;

  get signal(): AbortSignal {
    return this.controller.signal;
  }

  get aborted(): boolean {
    return this.controller.signal.aborted;
  }

  register(cleanup: () => Promise<void> | void): void {
    if (this.disposed) {
      Promise.resolve(cleanup()).catch(() => {});
      return;
    }
    this.cleanups.push(cleanup);
  }

  async abortAndDispose(reason = 'operator-stop'): Promise<readonly string[]> {
    if (!this.controller.signal.aborted) {
      this.controller.abort(reason);
    }
    return this.dispose();
  }

  async dispose(): Promise<readonly string[]> {
    if (this.disposed) return [];
    this.disposed = true;
    const errors: string[] = [];
    while (this.cleanups.length > 0) {
      const fn = this.cleanups.pop()!;
      try {
        await fn();
      } catch (err) {
        errors.push(err instanceof Error ? err.message : String(err));
      }
    }
    return errors;
  }
}
