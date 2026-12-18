import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { SpectatorChatPanel } from "@/components/watch/SpectatorChatPanel";
import type { SpectatorChatMessage } from "@/hook/useSpectatorSocket";

const messages: SpectatorChatMessage[] = [
  {
    id: 1,
    user: "Alice",
    message: "Good game",
    receivedAt: new Date("2026-12-16T17:00:00.000Z").getTime(),
  },
  {
    id: 2,
    user: "Bob",
    message: "Nice move",
    receivedAt: new Date("2026-12-16T17:01:00.000Z").getTime(),
  },
];

describe("SpectatorChatPanel", () => {
  it("renders received messages, sender names, and receipt times", () => {
    const { container } = render(
      <SpectatorChatPanel
        status="connected"
        messages={messages}
        notice={null}
        canSend
        onSend={vi.fn()}
      />,
    );

    expect(screen.getByText("Good game")).toBeInTheDocument();
    expect(screen.getByText("Nice move")).toBeInTheDocument();
    expect(screen.getByText("Alice")).toBeInTheDocument();
    expect(screen.getByText("Bob")).toBeInTheDocument();
    expect(container.querySelectorAll("time")).toHaveLength(2);
  });

  it("does not submit empty input and submits with Enter", async () => {
    const user = userEvent.setup();
    const onSend = vi.fn(() => true);
    render(
      <SpectatorChatPanel
        status="connected"
        messages={[]}
        notice={null}
        canSend
        onSend={onSend}
      />,
    );
    const input = screen.getByRole("textbox", { name: "Write a chat message" });
    const button = screen.getByRole("button", { name: "Send" });

    expect(button).toBeDisabled();
    await user.type(input, "   ");
    expect(onSend).not.toHaveBeenCalled();

    await user.clear(input);
    await user.type(input, "Hello everyone{Enter}");

    expect(onSend).toHaveBeenCalledWith("Hello everyone");
    expect(input).toHaveValue("");
  });

  it("keeps the draft when the message cannot be sent and shows moderation feedback", async () => {
    const user = userEvent.setup();
    render(
      <SpectatorChatPanel
        status="connected"
        messages={[]}
        notice={{ kind: "rejected", message: "Your message was blocked." }}
        canSend
        onSend={vi.fn(() => false)}
      />,
    );
    const input = screen.getByRole("textbox", { name: "Write a chat message" });

    expect(screen.getByRole("alert")).toHaveTextContent("Your message was blocked.");
    await user.type(input, "Try again{Enter}");

    expect(input).toHaveValue("Try again");
  });

  it("shows a disconnected state and does not send while offline", () => {
    const onSend = vi.fn();
    render(
      <SpectatorChatPanel
        status="disconnected"
        messages={[]}
        notice={null}
        canSend={false}
        onSend={onSend}
      />,
    );

    expect(screen.getByTestId("chat-connection-status")).toHaveTextContent("Chat disconnected");
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    const form = screen.getByRole("textbox", { name: "Write a chat message" }).closest("form");
    if (form) {
      fireEvent.submit(form);
    }
    expect(onSend).not.toHaveBeenCalled();
  });

  it("shows a connecting state while the spectator socket is loading", () => {
    render(
      <SpectatorChatPanel
        status="reconnecting"
        messages={[]}
        notice={null}
        canSend={false}
        onSend={vi.fn()}
      />,
    );

    expect(screen.getByTestId("chat-connection-status")).toHaveTextContent(
      "Connecting to chat",
    );
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
  });
});
