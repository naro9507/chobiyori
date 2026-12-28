import { useQuery } from "@tanstack/react-query"
import { create } from "zustand"
import { createJSONStorage, persist } from "zustand/middleware"
import { callCommand } from "@/lib/tauri"
import { type FilingType, type TaxStatus, useSetupStatus } from "./setup"

/** Rust 側 `db::setup::FiscalYear` と同じ形。新しい年が先。 */
export type FiscalYear = {
	year: number
	filingType: FilingType
	taxStatus: TaxStatus
	/** 課税として扱う最初の日（年の途中でインボイスに登録した年は登録日）。免税の年度は null */
	taxableFrom: string | null
	closed: boolean
}

export function useFiscalYears() {
	return useQuery({
		queryKey: ["fiscal-years"],
		queryFn: () => callCommand<FiscalYear[]>("list_fiscal_years"),
		retry: false,
		// 画面の枠とメニューが使う。失敗したとき読み直しを繰り返さないようにする
		retryOnMount: false,
	})
}

type YearState = {
	/** 選んだ年度。null なら最も新しい年度 */
	selected: number | null
	/** 年度を選んだ暦年。年が明けたら、前の年に選んだ年度は使わない */
	selectedIn: number | null
	select: (year: number) => void
}

/** サイドメニューで選んだ年度。端末ごとの好みなので、WebView のストレージに置く。 */
export const useYearStore = create<YearState>()(
	persist(
		(set) => ({
			selected: null,
			selectedIn: null,
			select: (selected) =>
				set({ selected, selectedIn: new Date().getFullYear() }),
		}),
		{
			name: "dcs-fiscal-year",
			storage: createJSONStorage(() => localStorage),
			partialize: ({ selected, selectedIn }) => ({ selected, selectedIn }),
			// 選んだ暦年を持たない前の版の保存は、いつ選んだか分からないので引き継がない
			merge: (persisted, current) => {
				const saved = persisted as Partial<YearState> | null | undefined
				if (
					typeof saved?.selected !== "number" ||
					typeof saved.selectedIn !== "number"
				)
					return current
				return {
					...current,
					selected: saved.selected,
					selectedIn: saved.selectedIn,
				}
			},
		}
	)
)

/**
 * いま開いている年度。サイドメニューで選んだ年度があればそれ、なければ最も新しい年度。
 * ただし、年が明ける前に翌年度へ繰り越したときは、今年の年度を開く（今年の記帳が続くため）。
 * 前の暦年に選んだ年度は使わない。選んだ年度を覚えたままにすると、年が明けて新しい年度が
 * できても前の年度が開き、新しい年の取引を前の年度の日付で入力してしまうため。
 * 初期設定の前は null。
 */
export function useFiscalYear(today = new Date()) {
	const latest = useSetupStatus().data?.fiscalYear ?? null
	const years = useFiscalYears()
	const stored = useYearStore((state) => state.selected)
	const selectedIn = useYearStore((state) => state.selectedIn)
	const selected =
		selectedIn !== null && selectedIn < today.getFullYear() ? null : stored
	if (selected !== null && selected !== latest) {
		// 選んだ年度があるか分かるまで待つ（最も新しい年度を読んでから読み直さないように）
		if (years.isPending) return null
		if (years.data?.some((y) => y.year === selected)) return selected
	}
	if (selected === null && latest !== null && latest > today.getFullYear()) {
		if (years.isPending) return null
		const current = years.data?.find((y) => y.year <= today.getFullYear())
		if (current) return current.year
	}
	return latest
}
