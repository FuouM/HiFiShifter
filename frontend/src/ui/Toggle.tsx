/**
 * 布尔控件原语：`AppCheckbox` 与 `AppSwitch`。
 *
 * 【为什么不再用 Radix 的 Checkbox / Switch】两者的外观来自 SoulWindow 的
 * `.sw-check-input` 与 `.ds-switch`（见 `soulwindow/css` 的 components 层），
 * 与按钮、分段开关同属一套 WinForms 风格的控件。Radix 版本自带一套圆角与
 * 强调色，和周围的 SoulWindow 控件放在一起会显得不是同一个应用。
 *
 * 【契约与 Radix 保持一致】`checked` / `onCheckedChange` / `disabled` / `id` /
 * `aria-label` 的名字与语义沿用 Radix，调用方只需换组件名：
 * - 复选框是原生 `<input type="checkbox">`（`appearance: none`），因此放进
 *   `<label>` 里点文案即可切换，`id` + `htmlFor` 也照常工作；
 * - 开关是 `<button role="switch" aria-checked>`，与 Radix 的可访问结构相同。
 */
import { useEffect, useRef, type CSSProperties } from "react";

import { cx } from "./cx";

/** Radix 的复选框可以是半选；原生 input 用 `indeterminate` 属性表达同一状态。 */
export type AppCheckedState = boolean | "indeterminate";

interface ToggleBaseProps {
    id?: string;
    disabled?: boolean;
    className?: string;
    style?: CSSProperties;
    "aria-label"?: string;
    "aria-describedby"?: string;
}

export interface AppCheckboxProps extends ToggleBaseProps {
    checked: AppCheckedState;
    onCheckedChange: (checked: boolean) => void;
}

export function AppCheckbox({ checked, onCheckedChange, className, ...rest }: AppCheckboxProps) {
    const ref = useRef<HTMLInputElement>(null);
    const indeterminate = checked === "indeterminate";

    // `indeterminate` 只有 DOM 属性，没有对应的 HTML 特性，必须在挂载后设置。
    useEffect(() => {
        if (ref.current) ref.current.indeterminate = indeterminate;
    }, [indeterminate]);

    return (
        <input
            ref={ref}
            type="checkbox"
            className={cx("sw-check-input", className)}
            checked={checked === true}
            aria-checked={indeterminate ? "mixed" : undefined}
            onChange={(event) => onCheckedChange(event.currentTarget.checked)}
            {...rest}
        />
    );
}

export interface AppSwitchProps extends ToggleBaseProps {
    checked: boolean;
    onCheckedChange: (checked: boolean) => void;
}

export function AppSwitch({
    checked,
    onCheckedChange,
    disabled,
    className,
    ...rest
}: AppSwitchProps) {
    return (
        <button
            type="button"
            role="switch"
            aria-checked={checked}
            data-state={checked ? "checked" : "unchecked"}
            disabled={disabled}
            className={cx("ds-switch", checked && "checked", className)}
            onClick={() => onCheckedChange(!checked)}
            {...rest}
        >
            <span className="ds-switch-track" aria-hidden="true">
                <span className="ds-switch-thumb" />
            </span>
        </button>
    );
}
