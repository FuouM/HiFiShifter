/**
 * Search and matching settings: a global dialog (not tied to any one panel).
 * Design notes: docs/frontend/components/layout/SearchSettingsDialog.md
 */

import { useAppDispatch, useAppSelector } from "../../app/hooks";
import { useI18n } from "../../i18n/I18nProvider";
import {
    SEARCH_MODE_LABEL_KEY,
    effectiveSearchMode,
    searchModePatch,
    type SearchMode,
    type SearchSettings,
} from "../../features/search/searchSettings";
import { persistUiSettings } from "../../features/session/thunks/runtimeThunks";
import { setSearchSettings } from "../../features/session/slices/appPrefsSlice";
import { AppSelect } from "../../ui";
import { AppDialog } from "../../ui/Dialog";
import { AppField, AppForm, AppSwitchRow } from "../../ui/Field";
import { selectSearchSettings } from "../../features/session/selectors/editorPrefs";

const MODES: readonly SearchMode[] = ["off", "smart", "fuzzy"];

interface Props {
    open: boolean;
    onOpenChange: (open: boolean) => void;
}

export function SearchSettingsDialog({ open, onOpenChange }: Props) {
    const dispatch = useAppDispatch();
    const settings = useAppSelector(selectSearchSettings);
    const { tf } = useI18n();

    /** 改动即写入全局设置并持久化（与其它设置对话框一致，不需要「应用」按钮）。 */
    const update = (patch: Partial<SearchSettings>) => {
        dispatch(setSearchSettings(patch));
        void dispatch(persistUiSettings());
    };

    const activeMode = effectiveSearchMode(settings);

    return (
        <AppDialog
            open={open}
            onOpenChange={onOpenChange}
            title={tf("search_settings_title")}
            description={tf("search_settings_desc")}
            size="sm"
            actions={[{ id: "close", label: tf("close"), onClick: () => onOpenChange(false) }]}
        >
            <AppForm booleanRow="leading">
                <AppField label={tf("search_match_mode")}>
                    <AppSelect
                        value={activeMode}
                        onValueChange={(value) => update(searchModePatch(value as SearchMode))}
                        options={MODES.map((mode) => ({
                            value: mode,
                            label: tf(SEARCH_MODE_LABEL_KEY[mode]),
                        }))}
                    />
                </AppField>

                {/*
                  三个子开关各自独立：韩文初声对中文用户是纯噪音，日文长音对韩文用户
                  是纯噪音。让它们各自可关，比一个「宽松匹配」总开关更精确。
                */}
                <AppSwitchRow
                    control="checkbox"
                    label={tf("search_translit_heteronym")}
                    checked={settings.heteronym}
                    disabled={!settings.translit}
                    onCheckedChange={(checked) => update({ heteronym: checked })}
                />
                <AppSwitchRow
                    control="checkbox"
                    label={tf("search_translit_long_vowel")}
                    checked={settings.japaneseLongVowel}
                    disabled={!settings.translit}
                    onCheckedChange={(checked) => update({ japaneseLongVowel: checked })}
                />
                <AppSwitchRow
                    control="checkbox"
                    label={tf("search_translit_choseong")}
                    checked={settings.koreanChoseong}
                    disabled={!settings.translit}
                    onCheckedChange={(checked) => update({ koreanChoseong: checked })}
                />
                <AppSwitchRow
                    control="checkbox"
                    label={tf("search_show_match_reason")}
                    checked={settings.showMatchReason}
                    onCheckedChange={(checked) => update({ showMatchReason: checked })}
                />
            </AppForm>
        </AppDialog>
    );
}
