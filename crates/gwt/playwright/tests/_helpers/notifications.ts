import type { Locator } from "@playwright/test";

/** Empties the open Notifications screen; the button is off while it has none. */
export async function clearNotifications(screen: Locator): Promise<void> {
  const clear = screen.getByRole("button", { name: "Clear all", exact: true });
  if (await clear.isEnabled()) await clear.click();
}
