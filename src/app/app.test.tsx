import { createMemoryHistory, RouterProvider } from "@tanstack/react-router"
import { mockIPC } from "@tauri-apps/api/mocks"
import { render, screen, within } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { useSettingsStore } from "@/stores/settings-store"
import { navItems } from "./navigation"
import { AppProviders } from "./providers"
import { createAppRouter } from "./router"

function renderApp(path = "/") {
	const router = createAppRouter(
		createMemoryHistory({ initialEntries: [path] })
	)
	render(
		<AppProviders>
			<RouterProvider router={router} />
		</AppProviders>
	)
	return router
}

beforeEach(() => {
	useSettingsStore.setState({ locale: "ja", theme: "light" })
})

afterEach(() => {
	vi.unstubAllEnvs()
})

describe("アプリの枠", () => {
	it("サイドメニューに全画面へのリンクがある", async () => {
		renderApp()
		const nav = await screen.findByRole("navigation", {
			name: "メインメニュー",
		})
		expect(within(nav).getAllByRole("link")).toHaveLength(navItems.length)
	})

	it("メニューから画面を移動できる", async () => {
		const user = userEvent.setup()
		const router = renderApp()
		await screen.findByRole("heading", { level: 1, name: "ホーム" })

		await user.click(screen.getByRole("link", { name: "ヘルプ" }))

		expect(
			await screen.findByRole("heading", { level: 1, name: "ヘルプ" })
		).toBeInTheDocument()
		expect(
			screen.getByRole("heading", { level: 2, name: "はじめての方へ" })
		).toBeInTheDocument()
		expect(router.state.location.pathname).toBe("/help")
	})

	it("ヘルプから設定されたログイン不要の受付フォームを開ける", async () => {
		const user = userEvent.setup()
		vi.stubEnv(
			"VITE_CHOBIYORI_FEEDBACK_FORM_URL",
			"https://example.com/feedback"
		)
		renderApp("/help")
		const form = await screen.findByRole("link", {
			name: "受付フォームを開く",
		})

		expect(form).toHaveAttribute("href", "https://example.com/feedback")
		expect(form).toHaveAccessibleDescription(/ログイン不要/)

		const ipc = vi.fn(() => null)
		mockIPC(ipc)
		await user.click(form)
		expect(ipc).toHaveBeenCalledWith("open_feedback_form", {})
	})

	it.each(["", "http://example.com/feedback", "https://user@example.com"])(
		"受付フォームの URL が未設定または無効ならリンクを表示しない (%s)",
		async (url) => {
			vi.stubEnv("VITE_CHOBIYORI_FEEDBACK_FORM_URL", url)
			renderApp("/help")
			await screen.findByRole("heading", { level: 2, name: "はじめての方へ" })
			expect(
				screen.queryByRole("link", { name: "受付フォームを開く" })
			).not.toBeInTheDocument()
		}
	)

	it("ブラウザでホームを開いても、アプリの状態は表示しない", async () => {
		renderApp()
		await screen.findByRole("heading", { level: 1, name: "ホーム" })
		expect(screen.queryByText("アプリの状態")).not.toBeInTheDocument()
		expect(
			screen.queryByText(/ブラウザで画面だけを表示しています/)
		).not.toBeInTheDocument()
	})
})

describe("設定", () => {
	it("設定を開くと見出しと説明が並び、書類から登録番号の入力欄へ移動できる", async () => {
		const user = userEvent.setup()
		renderApp("/settings")
		const documents = await screen.findByRole("button", {
			name: "発行する書類・メール",
		})
		expect(documents).toHaveAttribute("aria-expanded", "false")
		expect(documents).toHaveAccessibleDescription(
			/見積書・納品書・請求書・領収書/
		)
		const business = screen.getByRole("button", { name: "事業者情報・申告" })
		expect(business).toHaveAttribute("aria-expanded", "false")

		await user.click(documents)
		await user.click(
			screen.getByRole("button", {
				name: "書類に載せるインボイス登録番号を変更",
			})
		)
		expect(business).toHaveAttribute("aria-expanded", "true")
		expect(screen.getByPlaceholderText("T1234567890123")).toHaveFocus()
	})

	it("言語を英語に切り替えると、メニューが英語になる", async () => {
		const user = userEvent.setup()
		renderApp("/settings")
		await user.click(
			await screen.findByRole("button", { name: "画面の言語・配色" })
		)

		await user.click(await screen.findByRole("radio", { name: "English" }))

		expect(
			await screen.findByRole("navigation", { name: "Main menu" })
		).toBeInTheDocument()
		expect(
			screen.getByRole("link", { name: "Transactions" })
		).toBeInTheDocument()
		expect(document.documentElement.lang).toBe("en")
		expect(useSettingsStore.getState().locale).toBe("en")
	})

	it("ダークを選ぶと、画面全体がダークになる", async () => {
		const user = userEvent.setup()
		renderApp("/settings")
		await user.click(
			await screen.findByRole("button", { name: "画面の言語・配色" })
		)

		await user.click(await screen.findByRole("radio", { name: "ダーク" }))

		expect(document.documentElement).toHaveClass("dark")
		expect(screen.getByText("テーマを変更しました。")).toBeVisible()
	})
})
