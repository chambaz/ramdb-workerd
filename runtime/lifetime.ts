// Standalone JS has no request lifetime. In workerd the module table
// supplies cloudflare:workers.waitUntil for the same import.
export function waitUntil(_completion: Promise<void>): void {}
