/**
 * Design-system entry (`@hs/ui`): the public barrel of tokens → primitives → composition shells.
 * New primitives must be exported here and take visual values only from the token layer.
 * Design notes: docs/frontend/ui/index.md
 */
// `cx` / `ClassValue` 刻意不导出：它们只在 src/ui 内部使用（作为原语的实现细节）。
// 对外暴露一个无人使用的类名工具，只会让"公共 API"这个说法变模糊 ——
// 第三方需要类名合并时直接依赖 `clsx` 即可。

export {
    AppButton,
    AppIconButton,
    type AppButtonIntent,
    type AppButtonProps,
    type AppButtonSize,
    type AppIconButtonProps,
    type AppIconSize,
} from "./Button";

export {
    AppForm,
    AppField,
    AppTextField,
    AppFormSection,
    AppSwitchRow,
    type AppFieldLabelWidth,
    type AppFieldProps,
    type AppTextFieldProps,
    type AppFormProps,
    type AppFormSectionProps,
    type AppSwitchRowProps,
} from "./Field";

export {
    AppCheckbox,
    AppSwitch,
    type AppCheckboxProps,
    type AppCheckedState,
    type AppSwitchProps,
} from "./Toggle";

export { AppChoiceList, type AppChoiceListProps, type AppChoiceOption } from "./ChoiceList";

export {
    AppSegmentedControl,
    type AppSegmentedControlProps,
    type AppSegmentedOption,
} from "./SegmentedControl";
export {
    AppAnchoredMenu,
    AppContextMenu,
    AppSubMenu,
    type AppAnchoredMenuProps,
    type AppContextMenuProps,
    type AppMenuItemSpec,
    type AppSubMenuProps,
} from "./Menu";

export { MenuScrollScope, type MenuScrollScopeProps } from "./MenuScrollScope";

export { AppMenuBarItem, type AppMenuBarItemProps } from "./AppMenuBarItem";

export {
    AppConfirmDialog,
    AppDialog,
    AppNoticeDialog,
    type AppConfirmDialogProps,
    type AppDialogAction,
    type AppDialogProps,
    type AppDialogSize,
    type AppNoticeDialogProps,
} from "./Dialog";

export { DialogSplit, type DialogSplitProps } from "./DialogSplit";

export { useDialogDraft } from "./useDialogDraft";

export {
    useRepeatPress,
    type RepeatPressHandlers,
    type RepeatPressOptions,
} from "./useRepeatPress";

export { useMenuShortcut } from "./useMenuShortcut";

export { isShortcutSuppressed } from "./shortcutScope";

export { AppListRow, type AppListRowDensity, type AppListRowProps } from "./ListRow";

export { AppSelect, type AppSelectEntry, type AppSelectItem, type AppSelectProps } from "./Select";

export { AppNumberField, type AppNumberFieldProps } from "./NumberField";

export { AppSlider, AppSliderReadout, type AppSliderProps } from "./Slider";

export { SlotText, type SlotTextProps } from "./SlotText";

export { AppBusy, AppEmptyState, type AppBusyProps, type AppEmptyStateProps } from "./State";

export { AppStatusChip, type AppStatusChipProps, type AppStatusTone } from "./StatusChip";
