import { mockIPC } from "@tauri-apps/api/mocks"
import { render, screen } from "@testing-library/react"
import userEvent from "@testing-library/user-event"
import { expect, it, vi } from "vitest"
import { AppProviders } from "@/app/providers"
import { useSettingsStore } from "@/stores/settings-store"
import { HandoffCard } from "./handoff-card"

it("番号が表示されても、利用者の確認まで登録を承認しない", async () => {
	useSettingsStore.setState({ locale: "ja", theme: "light" })
	const user = userEvent.setup()
	let phase = "compare"
	const ipc = vi.fn((command: string) => {
		switch (command) {
			case "handoff_registered":
				return false
			case "handoff_start":
				return "123456abcdef"
			case "handoff_status":
				return { id: "123456abcdef", phase, code: "284016", peers: [] }
			case "handoff_confirm":
				phase = "confirmed"
				return null
			case "handoff_stop":
				return null
			default:
				throw new Error(command)
		}
	})
	mockIPC(ipc)
	render(
		<AppProviders>
			<HandoffCard />
		</AppProviders>
	)
	const start = await screen.findByRole("button", { name: "端末を登録" })
	expect(ipc.mock.calls.some(([command]) => command === "handoff_start")).toBe(
		false
	)
	await user.click(start)
	expect(await screen.findByText("284016")).toBeInTheDocument()
	expect(
		ipc.mock.calls.some(([command]) => command === "handoff_confirm")
	).toBe(false)
	await user.click(screen.getByRole("button", { name: "同じ番号を確認した" }))
	expect(
		await screen.findByText("相手のPCでの確認を待っています。")
	).toBeInTheDocument()
})
