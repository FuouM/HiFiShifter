/**
 * Boolean control primitives `AppCheckbox` and `AppSwitch`, styled from SoulWindow with a Radix-compatible contract.
 * Design notes: docs/frontend/ui/Toggle.md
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
