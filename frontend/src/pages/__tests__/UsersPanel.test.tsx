import { describe, expect, test, vi, beforeEach } from "vitest";
import { render, screen, within, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import type { AdminUser } from "../../lib/api";

// 25 users (user01..user25) so the table spans two pages of 20.
const users: AdminUser[] = Array.from({ length: 25 }, (_, i) => {
  const n = String(i + 1).padStart(2, "0");
  return {
    id: `id-${n}`,
    username: `user${n}`,
    email: `user${n}@example.com`,
    role: "User",
    is_admin: 0,
    banned_at: null,
    storage_usage_bytes: 0,
    storage_quota_bytes: null,
    created_at: "2026-01-01T00:00:00Z",
  };
});

vi.mock("../../lib/api", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../lib/api")>();
  return {
    ...actual,
    adminApi: {
      ...actual.adminApi,
      listUsers: vi.fn(() => Promise.resolve({ data: users })),
    },
  };
});

const { UsersPanel } = await import("../Admin");

function renderPanel() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <UsersPanel currentUserId="id-00" />
    </QueryClientProvider>,
  );
}

// Data rows only: skip the header row.
const dataRows = () => screen.getAllByRole("row").slice(1);
const firstUsername = () => dataRows()[0].textContent ?? "";

describe("UsersPanel table", () => {
  beforeEach(() => {
    vi.clearAllMocks();
  });

  test("shows 20 users per page and pages forward", async () => {
    const user = userEvent.setup();
    renderPanel();

    const pageLabel = await screen.findByText(/Page 1 of 2/);
    expect(dataRows()).toHaveLength(20);

    const [, next] = within(pageLabel.parentElement!).getAllByRole("button");
    await user.click(next);

    expect(screen.getByText(/Page 2 of 2/)).toBeTruthy();
    expect(dataRows()).toHaveLength(5);
  });

  test("global search filters rows across columns", async () => {
    const user = userEvent.setup();
    renderPanel();
    await screen.findByText(/Page 1 of 2/);

    await user.type(screen.getByPlaceholderText("Search users…"), "user1");

    // user10..user19
    await waitFor(() => expect(dataRows()).toHaveLength(10));
    expect(screen.getByText("10 / 25")).toBeTruthy();
    expect(screen.queryByText(/Page \d of/)).toBeNull();
  });

  test("clicking the Username header sorts ascending, then descending", async () => {
    const user = userEvent.setup();
    renderPanel();
    await screen.findByText(/Page 1 of 2/);

    const header = screen.getByRole("columnheader", { name: /Username/ });
    const sortButton = within(header).getByRole("button");

    await user.click(sortButton);
    expect(firstUsername()).toContain("user01");

    await user.click(sortButton);
    expect(firstUsername()).toContain("user25");
  });
});
