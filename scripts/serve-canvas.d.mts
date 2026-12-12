/** Types for `serve-canvas.mjs`, for the TypeScript that imports it. */
export declare const CANVAS_DIR: string;
export interface CanvasServer {
  readonly origin: string;
  close(): Promise<undefined>;
  readonly child: { kill(): void };
}
export declare function serveCanvas(port: number, dir?: string): Promise<CanvasServer>;
