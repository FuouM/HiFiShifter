/**
 * "Pinyin matching" toggle: left click switches on/off, right click opens the full menu.
 * Design notes: docs/frontend/components/layout/search/SearchTranslitToggle.md
 */

import { useRef, useState } from "react";

import { useI18n } from "../../../i18n/I18nProvider";
import {
    SEARCH_MODE_LABEL_KEY,
    effectiveSearchMode,
    searchModePatch,
    type SearchMode,
    type SearchSettings,
} from "../../../features/search/searchSettings";
import { AppAnchoredMenu, AppIconButton } from "../../../ui";
import type { AppMenuItemSpec } from "../../../ui";

const MODES: readonly SearchMode[] = ["off", "smart", "fuzzy"];

export interface SearchTranslitToggleProps {
    settings: SearchSettings;
    /** 部分更新；调用方负责持久化。 */
    onChange: (patch: Partial<SearchSettings>) => void;
    /**
     * 正则模式是否激活。正则作用于**原文**，与转写互斥 —— 此时开关仍然显示真实
     * 设置（点击它切换的也仍是那个设置），只在提示里说明「此刻不生效」。
     * 让按钮显示成「关」会是假话：用户点一下它反而打开了转写。
     */
    regexActive?: boolean;
    /**
     * 按钮边长。同一行里的按钮应取同一尺寸。
     *
     * 接受 CSS 长度而不只是数字：调用方通常希望写 `var(--qt-ctl-md)` 这类**令牌**
     * 而不是再抄一遍 `24`，否则同一个尺寸会在两处各有一个来源。
     */
    size?: number | string;
    /** 「在设置中管理…」的跳转；省略则菜单里不出现该项。 */
    onOpenSettings?: () => void;
}

export function SearchTranslitToggle({
    settings,
    onChange,
    regexActive = false,
    size = 22,
    onOpenSettings,
}: SearchTranslitToggleProps) {
    const { t } = useI18n();
    const [menuOpen, setMenuOpen] = useState(false);
    const anchorRef = useRef<HTMLSpanElement | null>(null);
    const menuRef = useRef<HTMLDivElement | null>(null);
    const mode = effectiveSearchMode(settings);
    const tooltip = `${t("search_match_mode")}: ${
        regexActive ? t("search_regex_disables_translit") : t(SEARCH_MODE_LABEL_KEY[mode])
    }`;

    const items: AppMenuItemSpec[] = [
        ...MODES.map((candidate) => ({
            key: `mode-${candidate}`,
            label: t(SEARCH_MODE_LABEL_KEY[candidate]),
            checked: mode === candidate,
            onSelect: () => onChange(searchModePatch(candidate)),
        })),
        {
            key: "heteronym",
            label: t("search_translit_heteronym"),
            checked: settings.heteronym,
            disabled: !settings.translit,
            separatorBefore: true,
            onSelect: () => onChange({ heteronym: !settings.heteronym }),
        },
        {
            key: "longVowel",
            label: t("search_translit_long_vowel"),
            checked: settings.japaneseLongVowel,
            disabled: !settings.translit,
            onSelect: () => onChange({ japaneseLongVowel: !settings.japaneseLongVowel }),
        },
        {
            key: "choseong",
            label: t("search_translit_choseong"),
            checked: settings.koreanChoseong,
            disabled: !settings.translit,
            onSelect: () => onChange({ koreanChoseong: !settings.koreanChoseong }),
        },
        {
            key: "matchReason",
            label: t("search_show_match_reason"),
            checked: settings.showMatchReason,
            separatorBefore: true,
            onSelect: () => onChange({ showMatchReason: !settings.showMatchReason }),
        },
        ...(onOpenSettings
            ? [
                  {
                      key: "settings",
                      label: t("search_settings_title"),
                      separatorBefore: true,
                      onSelect: onOpenSettings,
                  },
              ]
            : []),
    ];

    return (
        // 锚点外壳：菜单贴在按钮下方展开（与工具栏上的其它"右键还有选项"的按钮同一种弹出面）。
        <span ref={anchorRef} style={{ display: "inline-flex" }} data-hs-context-menu>
            <AppIconButton
                icon="文A"
                tooltip={tooltip}
                active={settings.translit}
                // 左键只翻总开关：`mode` 原样保留，所以关掉再打开会回到用户上次的宽严。
                onClick={() => onChange({ translit: !settings.translit })}
                onContextMenu={(event) => {
                    // 右键不是「另一种点击」而是「打开这个控件的完整设置」。
                    event.preventDefault();
                    event.stopPropagation();
                    setMenuOpen(true);
                }}
                className="search-translit-toggle"
                style={{ fontSize: "var(--qt-fs-micro)", width: size, height: size }}
            />
            <AppAnchoredMenu
                open={menuOpen}
                anchorRef={anchorRef}
                menuRef={menuRef}
                ariaLabel={t("search_match_mode")}
                onClose={() => setMenuOpen(false)}
                items={items}
            />
        </span>
    );
}
