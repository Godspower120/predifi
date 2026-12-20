import { fireEvent, render, screen } from "@testing-library/react";
import { NetworkReadinessBanner } from "@/components/NetworkReadinessBanner";

it("distinguishes read-only browsing and offers a readiness recheck", () => {
  const recheck = jest.fn();
  render(
    <NetworkReadinessBanner
      readiness={{
        mode: "read-only",
        reason: "Mainnet transactions have not been released. Browsing is read-only.",
      }}
      onRecheck={recheck}
    />,
  );
  expect(screen.getByRole("status")).toHaveTextContent("Read-only network.");
  fireEvent.click(screen.getByRole("button", { name: "Recheck readiness" }));
  expect(recheck).toHaveBeenCalledTimes(1);
});

it.each(["testnet", "mainnet-ready"] as const)("does not label %s as read-only", (mode) => {
  render(<NetworkReadinessBanner readiness={{ mode, reason: null }} onRecheck={() => {}} />);
  expect(screen.queryByRole("status")).not.toBeInTheDocument();
});
