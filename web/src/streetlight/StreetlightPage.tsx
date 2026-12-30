export function StreetlightPage(props: { onOpen: () => void }) {
  return (
    <main class="page stream-page">
      <h1>Stream from a PC</h1>
      <div class="empty" data-region="grid" data-exit-left="rail">
        <p>Streetlight shows a computer's desktop and games on this TV, with sound. Use a gamepad, or a keyboard and mouse.</p>
        <p>The first time, enter the PIN it shows in Streetlight on the computer.</p>
        <button type="button" class="button primary" data-focusable data-action="Open Streetlight" onClick={props.onOpen} on:activate={props.onOpen}>Open Streetlight</button>
        <p class="sub">To come back here, hold <kbd>Select</kbd> + <kbd>Start</kbd> for two seconds, or <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>Q</kbd> on a keyboard. Back on the TV remote works too.</p>
      </div>
    </main>
  );
}
