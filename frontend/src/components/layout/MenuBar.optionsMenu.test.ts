/**
 * 「选项」菜单里的分割过渡设置入口。
 *
 * 【为什么是源码级断言】`MenuBar` 没有测试宿主（2000+ 行、二十多个来自 `App` 的
 * 回调，挂起来的成本远大于它守住的逻辑）。这条入口的全部内容就是三处接线：菜单项
 * 置位 → 对话框受同一个状态控制 → 对话框真的被渲染。少任何一处，症状都是
 * "菜单里有这一项，点了什么都不发生" —— 而这正是源码级断言能抓住的那一类。
 *
 * 与 `tests/timelineViewportGates.test.ts` 同一手法：门禁读源码，不装宿主。
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, test } from "vitest";

// The menu definition and the dialog host moved into `menuBar/` (menus are data).
const menuSource = readFileSync(
    join("src", "components", "layout", "menuBar", "optionsMenu.ts"),
    "utf8",
);
const dialogSource = readFileSync(
    join("src", "components", "layout", "menuBar", "MenuBarDialogs.tsx"),
    "utf8",
);

test("选项菜单有「分割过渡设置」项，且打开的是同一个对话框", () => {
    /*
     * 菜单条目现在是**数据**（`AppMenuItemSpec`）而不是 JSX：菜单表面只有一套，
     * 条目只有一个渲染路径。判据因此从 `onSelect={...}` 变成 `onSelect: ...`，
     * 但守的东西没变 —— 菜单项置位 → 同一个状态 → 对话框真的被渲染。
     */
    expect(menuSource).toContain('onSelect: () => openDialog("splitTransitionSettings")');
    // 菜单文案复用对话框标题（与吸附/网格、参数块、搜索设置同一口径）。
    expect(menuSource).toContain('tf("split_transition_settings_title")');
    // 对话框渲染，且 open 受同一个状态控制。
    expect(dialogSource).toMatch(
        /<SplitTransitionSettingsDialog\s+\{\.\.\.dialogProps\("splitTransitionSettings"\)\}/,
    );
});
