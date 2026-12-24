/**
 * Generates two stylesheets from SoulWindow's, without the rules this app cannot use:
 *   src/theme/soulwindow-core.pruned.css  from components.css and mobile.css
 *   src/theme/soulwindow-daw.pruned.css   from pro/daw.css
 *
 * daw.css styles SoulWindow's full DAW shell (`.daw-app`, menubar, transport,
 * meters, CodeMirror host...). HiFiShifter renders its own shell and uses only a
 * few `.daw-*` classes, and the unused rules pushed the CSS bundle over the
 * `check:bundle` budget. Since SoulWindow 1.2.0 the same goes for components.css (list box,
 * tree, toasts...) and mobile.css. This keeps every rule that could match and drops the rest.
 *
 * A rule is dropped only when each of its selectors names a class that nothing
 * could render: the class is not a word in app source, HTML entries or the
 * SoulWindow / Radix runtime JS, and no quoted string or `${}` template in that
 * code is a dash-prefix of it (Radix builds `rt-variant-solid` from "rt-variant").
 * Classes inside `:is()`, `:where()`, `:not()` and `:has()` never make a rule dead:
 * `:is(.win-button, .daw-tbtn)` still matches `.win-button`.
 *
 * A selector with `[data-layout...]` is dropped too: the runtime sets that attribute only when
 * `createSoulWindow` gets a `layout`, which `src/theme/soulwindow.ts` does not pass. The script
 * stops if that changes.
 *
 * Run after upgrading soulwindow:  node scripts/prune-soulwindow-daw-css.mjs [archiveDir]
 * Dropped rules are written to `<archiveDir>/<core|daw>.dropped.css` when a dir is given.
 */
import { mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import postcss from "postcss";

const CSS = "node_modules/soulwindow/css";
const TARGETS = [
    { name: "core", inputs: ["components.css", "mobile.css"] },
    { name: "daw", inputs: ["pro/daw.css"] },
];
const archiveDir = process.argv[2];

const walk = (dir) =>
    readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
        entry.isDirectory() ? walk(join(dir, entry.name)) : [join(dir, entry.name)],
    );

const appText = walk("src")
    .filter((file) => /\.(tsx?|html)$/.test(file) && !/\.test\./.test(file))
    .concat(["index.html", "detached.html", "plugin.html"])
    .map((file) => readFileSync(file, "utf8"));
const libText = ["node_modules/soulwindow/runtime", "node_modules/@radix-ui/themes/dist/esm"]
    .flatMap(walk)
    .filter((file) => /\.m?js$/.test(file))
    .map((file) => readFileSync(file, "utf8"));
const corpus = appText.concat(libText).join("\n");

const words = new Set(corpus.match(/[A-Za-z][\w-]*/g));
const templatePrefixes = [...corpus.matchAll(/([A-Za-z][\w-]*-)\$\{/g)].map((m) => m[1]);
const quotedPrefixes = new Set(
    [...corpus.matchAll(/["'`]([A-Za-z][\w-]*?)-?(?=["'`]|\$\{)/g)].map((m) => m[1]),
);
// "ds" and "sw" start most of SoulWindow's class names. Quoted alone they are something else (the
// resize edge "sw", the default storage prefix "sw-"), and would keep every rule. They count only
// when the app itself builds a name from "ds-" or "sw-".
for (const namespace of ["ds", "sw"]) {
    if (!new RegExp(`["'\`]${namespace}-["'\`]`).test(appText.join("\n")))
        quotedPrefixes.delete(namespace);
}
const classUsed = (name) =>
    words.has(name) ||
    templatePrefixes.some((prefix) => name.startsWith(prefix)) ||
    [...name.matchAll(/-/g)].some((dash) => quotedPrefixes.has(name.slice(0, dash.index)));
/** The selector with every parenthesised pseudo-function argument removed. */
function outsideParens(selector) {
    let depth = 0;
    let out = "";
    for (const ch of selector) {
        if (ch === "(") depth += 1;
        else if (ch === ")") depth -= 1;
        else if (depth === 0) out += ch;
    }
    return out;
}
if (/^\s*layout:/m.test(readFileSync("src/theme/soulwindow.ts", "utf8"))) {
    throw new Error("src/theme/soulwindow.ts sets a layout: keep the [data-layout] rules here");
}
if (/["']soulwindow\/vanilla["']/.test(appText.join("\n"))) {
    throw new Error("the app imports soulwindow/vanilla: add its JS to libText here");
}
const selectorDead = (selector) =>
    outsideParens(selector).includes("[data-layout") ||
    [...outsideParens(selector).matchAll(/\.([A-Za-z_][\w-]*)/g)].some((m) => !classUsed(m[1]));

/** The stylesheet without its dead rules; the removed ones are added to `dropped`. */
function prune(input, dropped) {
    const root = postcss.parse(readFileSync(input, "utf8"), { from: input });
    root.walkRules((rule) => {
        if (rule.parent?.type === "atrule" && /keyframes$/.test(rule.parent.name)) return;
        if (rule.selectors.every(selectorDead)) {
            dropped.push(rule.toString());
            rule.remove();
        }
    });
    // Media queries and other at-rules left empty by the removals.
    root.walkAtRules((atRule) => {
        if (atRule.nodes && atRule.nodes.every((node) => node.type === "comment")) atRule.remove();
    });
    return root.toString().replace(/^\/\*[\s\S]*?\*\/\s*/, "");
}

for (const { name, inputs } of TARGETS) {
    const output = `src/theme/soulwindow-${name}.pruned.css`;
    const dropped = [];
    const css = inputs.map((file) => prune(join(CSS, file), dropped)).join("\n");
    const sources = inputs.map((file) => `soulwindow/css/${file}`).join(" and ");
    const header = `/* GENERATED by scripts/prune-soulwindow-daw-css.mjs from ${sources}. Do not edit; rerun the script after upgrading soulwindow. */\n`;
    writeFileSync(output, header + css);
    if (archiveDir) {
        mkdirSync(archiveDir, { recursive: true });
        writeFileSync(join(archiveDir, `${name}.dropped.css`), dropped.join("\n\n") + "\n");
    }
    console.log(`kept ${output}; dropped ${dropped.length} rules`);
}
