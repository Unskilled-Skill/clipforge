export const CAPTURE_SCENARIOS = [
  {
    id: "baseline",
    label: "Baseline recording",
    instruction:
      "Play for ten seconds with game audio and microphone, then capture a sample.",
  },
  {
    id: "game-switch",
    label: "Switch games",
    instruction:
      "Switch from one detected game to another. Play for ten seconds in the second game, then verify its picture and sound.",
  },
  {
    id: "windowed",
    label: "Windowed game",
    instruction:
      "Use a smaller windowed game. Verify that the saved picture is centered, fitted and readable.",
  },
  {
    id: "secondary-monitor",
    label: "Secondary monitor",
    instruction:
      "Move the game to a monitor with a different resolution. Capture after ten seconds and check for cropping or black borders.",
  },
  {
    id: "sleep-wake",
    label: "Sleep and resume",
    instruction:
      "Sleep and wake the PC, resume the game for ten seconds, then check that recording and sound recovered.",
  },
  {
    id: "audio-device",
    label: "Change audio device",
    instruction:
      "Change the microphone or output device, including disconnect/reconnect. Resume play and verify the expected sounds.",
  },
  {
    id: "capture-restart",
    label: "Restart capture",
    instruction:
      "Restart capture from Health, wait for the buffer to arm, play for ten seconds and verify a fresh sample.",
  },
] as const;
