# Security

## Report a problem

Please do not open a public issue for a security problem. Use GitHub's private
reporting: the Security tab of this repo, then "Report a vulnerability".

Tell us what you found, how to repeat it, and which version of Updraft you used.
We will answer as soon as we can. This is a small volunteer project, so there is
no fixed deadline.

## What Updraft handles

- Your Gemini API key. It is stored in Windows Credential Manager. It is sent
  only to Google's Gemini API.
- Screen images, audio and text. They go from your PC straight to Google's
  Gemini API. There is no Updraft server.

## Good practice

- Download only from this repo's Releases page and check the SHA-256.
- Use a Gemini key made for Updraft, so you can delete it if you need to.
- Never paste your key into a chat, an issue or a screenshot. If you did, delete
  that key at https://aistudio.google.com/apikey and make a new one.

## Supported versions

Only the latest release gets fixes.

If you cannot use GitHub, email hello@sandeepagroup.us.ci.
