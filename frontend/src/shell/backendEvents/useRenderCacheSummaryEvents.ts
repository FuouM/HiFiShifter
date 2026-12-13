/**
 * Backend `render_cache_summary` → one-shot "N/M clips served from the render
 * cache" notice (only while the user enabled hit statistics).
 */
import { useAppSelector } from "../../app/hooks";
import { useI18n } from "../../i18n/I18nProvider";
import type { ShowNotice } from "../useStatusNotice";
import { useHostEvent } from "./useHostEvent";
import { selectRenderCache } from "../../features/session/selectors/editorPrefs";

export function useRenderCacheSummaryEvents(showNotice: ShowNotice): void {
    const { tf } = useI18n();
    const renderCacheShowHitStats = useAppSelector(
        (state) => selectRenderCache(state).showHitStats,
    );
    useHostEvent<{ diskHits?: number; total?: number }>(
        "render_cache_summary",
        (event) => {
            const payload = event?.payload ?? {};
            // 后端保证：这些是**工程级**累计值（分子按 clip 去重、分母是
            // 工程需要渲染的 clip 总数），且一次工程加载只在收敛后上报
            // 一次。不要在这里对多次事件做累加 —— 那正是"逐轮数字"的
            // 老毛病（6/6 → 5/35 → 156/465）。
            const hits = Number(payload.diskHits ?? 0);
            const total = Number(payload.total ?? 0);
            // 没有磁盘命中就不打扰用户（首次打开工程本就无缓存）。
            if (!(Number.isFinite(hits) && hits > 0 && total > 0)) return;
            // 各段都是完整分句、自身不带前导分隔符，由这里统一用
            // " · " 连接。
            const hitText = tf("status_render_cache_summary")
                .replace("{hits}", String(hits))
                .replace("{total}", String(total));
            showNotice(hitText);
        },
        renderCacheShowHitStats,
    );
}
