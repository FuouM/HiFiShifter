/*
 * Test-only minimal file-system declarations, so gate tests can read source text (including `.css`).
 * Avoids `types="node"`, which would pollute browser-code types.
 * Design notes: docs/frontend/ui/nodeFsShim.d.md
 */
declare module "node:fs" {
    export function readFileSync(path: string | URL, encoding: "utf8"): string;
    export function readdirSync(path: string | URL): string[];
    export function statSync(path: string): { isDirectory(): boolean };
    export function existsSync(path: string): boolean;
}

declare module "node:path" {
    export function join(...parts: string[]): string;
}
