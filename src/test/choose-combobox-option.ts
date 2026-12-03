import { screen } from "@testing-library/react"
import type { UserEvent } from "@testing-library/user-event"

export async function chooseComboboxOption(
	user: UserEvent,
	input: HTMLElement,
	name: string,
	query?: string
) {
	await user.click(input)
	if (query) await user.type(input, query, { skipClick: true })
	await user.click(await screen.findByRole("option", { name }))
}
