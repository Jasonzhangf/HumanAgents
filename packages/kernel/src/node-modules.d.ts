declare module 'node:crypto' {
  interface Hash {
    update(data: string | Uint8Array, encoding?: string): Hash;
    digest(encoding: 'hex'): string;
    digest(encoding: 'base64url'): string;
    digest(encoding: string): string;
    digest(): Buffer;
  }
  export function createHmac(algorithm: string, key: string | Uint8Array): Hash;
  export function randomBytes(size: number): Buffer;
  export function createHash(algorithm: string): Hash;
  export function randomUUID(): string;
  export function timingSafeEqual(left: Uint8Array, right: Uint8Array): boolean;
}

declare module 'node:fs' {
  export function existsSync(path: string): boolean;
  export function symlinkSync(target: string, path: string): void;
  export const constants: {
    readonly O_RDONLY: number;
    readonly O_RDWR: number;
    readonly O_CREAT: number;
    readonly O_NONBLOCK: number;
    readonly O_NOFOLLOW: number;
    readonly O_DIRECTORY: number;
  };
  export interface FSWatcher {
    close(): void;
    on(event: 'error', listener: (error: Error) => void): void;
    unref?(): void;
  }
  export function watch(
    path: string,
    listener: (eventType: string, filename: string | null | undefined) => void,
  ): FSWatcher;
}

declare module 'node:path' {
  export function basename(path: string): string;
  export function dirname(path: string): string;
  export function extname(path: string): string;
  export function isAbsolute(path: string): boolean;
  export function join(...paths: string[]): string;
  export function normalize(path: string): string;
  export function relative(from: string, to: string): string;
  export function resolve(...paths: string[]): string;
  export const sep: string;
}

declare module 'node:os' {
  export function homedir(): string;
  export function tmpdir(): string;
  export function networkInterfaces(): Record<string, readonly { readonly address: string; readonly family: string; readonly internal: boolean }[] | undefined>;
}

declare module 'node:url' {
  export function fileURLToPath(url: string | URL): string;
}

declare module 'node:child_process' {
  import type { EventEmitter } from 'node:events';

  interface ReadableLike extends EventEmitter {
    setEncoding(encoding: string): void;
  }

  interface WritableLike extends EventEmitter {
    write(chunk: string): boolean;
    end(): void;
  }

  interface ChildProcessLike extends EventEmitter {
    readonly pid?: number;
    readonly exitCode: number | null;
    readonly signalCode: string | null;
    readonly stdin: WritableLike;
    readonly stdout: ReadableLike;
    readonly stderr: ReadableLike;
    kill(signal?: string): boolean;
  }

  interface SpawnOptions {
    readonly cwd?: string;
    readonly env?: Record<string, string | undefined>;
    readonly detached?: boolean;
    readonly stdio?: readonly string[];
  }

  export function spawn(command: string, args?: readonly string[], options?: SpawnOptions): ChildProcessLike;
  export function execFileSync(file: string, args?: readonly string[], options?: { cwd?: string; encoding?: string; stdio?: string }): string;
}

declare module 'node:events' {
  export class EventEmitter {
    on(event: string, listener: (...args: any[]) => void): this;
    once(event: string, listener: (...args: any[]) => void): this;
    off(event: string, listener: (...args: any[]) => void): this;
    removeListener(event: string, listener: (...args: any[]) => void): this;
    emit(event: string, ...args: any[]): boolean;
  }
}

declare module 'node:fs/promises' {
  export interface FileHandle {
    writeFile(data: string | Uint8Array, encoding?: string): Promise<void>;
    sync(): Promise<void>;
    stat(): Promise<Stats>;
    close(): Promise<void>;
  }
  export interface Dirent {
    readonly name: string;
    isDirectory(): boolean;
    isFile(): boolean;
  }
  export interface Stats {
    readonly dev: number;
    readonly ino: number;
    readonly mode: number;
    readonly size: number;
    readonly mtimeMs: number;
    isDirectory(): boolean;
    isFile(): boolean;
  }
  export function appendFile(path: string, data: string, encoding?: string): Promise<void>;
  export function copyFile(src: string, dest: string, mode?: number): Promise<void>;
  export function mkdir(path: string, options?: { recursive?: boolean; mode?: number }): Promise<string | undefined>;
  export function link(oldPath: string, newPath: string): Promise<void>;
  export function open(path: string | URL, flags: string | number, mode?: number): Promise<FileHandle>;
  export function readFile(path: string | URL | FileHandle, encoding: 'utf8'): Promise<string>;
  export function readFile(path: string): Promise<Uint8Array>;
  export function readdir(path: string, options: { withFileTypes: true }): Promise<Dirent[]>;
  export function lstat(path: string): Promise<{ isFile(): boolean; isDirectory(): boolean; isSymbolicLink(): boolean; mode: number }>;
  export function stat(path: string): Promise<Stats>;
  export function chmod(path: string, mode: number): Promise<void>;
  export function rename(oldPath: string, newPath: string): Promise<void>;
  export function rm(path: string, options?: { recursive?: boolean; force?: boolean }): Promise<void>;
  export function truncate(path: string, length: number): Promise<void>;
  export function utimes(path: string, atime: Date | number, mtime: Date | number): Promise<void>;
  export function writeFile(path: string, data: string, encoding?: string): Promise<void>;
  export function realpath(path: string): Promise<string>;
}
declare module 'node:fs' {
  export function appendFileSync(path: string, data: string, encoding?: string): void;
  export function closeSync(fd: number): void;
  export function existsSync(path: string): boolean;
  export function mkdirSync(path: string, options?: { recursive?: boolean }): string | undefined;
  export function openSync(path: string, flags: string | number, mode?: number): number;
  export function readFileSync(path: string): string;
  export function readFileSync(path: string, encoding: 'utf8'): string;
  export function realpathSync(path: string): string;
  export function renameSync(oldPath: string, newPath: string): void;
  export function rmSync(path: string, options?: { recursive?: boolean; force?: boolean }): void;
  export function statSync(path: string): { readonly mtimeMs: number };
  export function writeFileSync(path: string, data: string, encoding?: string): void;
  export function writeSync(fd: number, data: string): number;
}

declare module 'node:zlib' {
  export function zstdDecompressSync(input: Uint8Array): Uint8Array;
}

declare const process: {
  readonly argv: readonly string[];
  readonly cwd: () => string;
  readonly env: { [key: string]: string | undefined };
  readonly execPath: string;
  readonly pid: number;
  readonly platform: string;
  readonly kill: (pid: number, signal?: string | number) => boolean;
  exitCode?: number;
};

declare const Buffer: {
  from(input: unknown, encoding?: string): Uint8Array & { toString(enc?: string): string };
  concat(list: readonly Uint8Array[]): Uint8Array & { toString(enc?: string): string };
};

declare module 'node:http' {
  export interface IncomingMessage extends AsyncIterable<Uint8Array> {
    readonly method?: string;
    readonly url?: string;
    on(event: string, listener: () => void): void;
  }
  export interface ServerResponse {
    writeHead(statusCode: number, headers?: Record<string, string>): void;
    write(chunk: string): boolean;
    end(chunk?: string): void;
  }
  export interface Server {
    listen(port: number, host?: string, cb?: () => void): void;
    address(): { address: string; family: string; port: number } | string | null;
    close(cb?: (error?: Error) => void): void;
  }
  export function createServer(handler: (req: IncomingMessage, res: ServerResponse) => void | Promise<void>): Server;
}

declare module 'node:util' {
  export function promisify<TArgs extends unknown[], TResult>(
    fn: (...args: [...TArgs, (err: unknown, result: TResult) => void]) => void,
  ): (...args: TArgs) => Promise<TResult>;
}

declare module 'node:fs' {
  export function readdirSync(path: string, options: { withFileTypes: true }): Array<{ name: string; isDirectory(): boolean }>;
  export function mkdtempSync(prefix: string): string;
}

declare module 'node:child_process' {
  export function execFile(
    file: string,
    args: readonly string[],
    options: { cwd?: string; env?: Record<string, string | undefined>; signal?: AbortSignal; maxBuffer?: number },
    cb: (err: unknown, stdout: string, stderr: string) => void,
  ): void;
}
