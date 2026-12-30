const form = document.querySelector('#keys');
const status = document.querySelector('#status');
form.addEventListener('submit', async (event) => {
  event.preventDefault();
  const data = new FormData(form);
  const code = data.get('code').trim();
  const tmdb = data.get('tmdb').trim();
  const omdb = data.get('omdb').trim();
  if (!tmdb && !omdb) {
    status.textContent = 'Enter at least one provider key.';
    return;
  }
  const submit = form.querySelector('button');
  submit.disabled = true;
  status.textContent = 'Saving…';
  try {
    const response = await fetch('/api/phone/keys', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ code, ...(tmdb ? { tmdb } : {}), ...(omdb ? { omdb } : {}) }),
    });
    if (!response.ok) throw new Error((await response.json()).error ?? 'Could not save keys.');
    form.reset();
    status.textContent = 'Keys saved. Return to Settings on the TV to apply any pending changes.';
  } catch (error) {
    status.textContent = error.message;
  } finally {
    submit.disabled = false;
  }
});
