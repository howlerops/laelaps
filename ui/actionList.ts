// Everything a person can do on the pages of an idea, once (the plan's piece 23, IDEA-036). A button
// names its action here, and the palette (Cmd/Ctrl+K), a shortcut and Teumi's tools go by the same
// list: none of them can do something the others cannot. ui/actions.test.mjs holds the screens and the
// hub's tools to it, and reads this file by itself: it imports nothing.
//
// An id is also its command in keys.json: `"command:edit-page": "w"` gives it other keys.
// Not here: answers to a question the page asks ("Keep it", "Delete"), and signing in.

export type Action = {
  /** What the palette calls it. One word for each state where the button's own words change. */
  label: string | Record<string, string>;
  /** More words that find it. */
  words?: readonly string[];
  /** The keys it starts with. */
  keys?: string;
  /** Its keys work while somebody types, too. */
  typing?: true;
  /** What Teumi does the same thing with (crates/hub/src/ideas/agent.rs). */
  tools?: readonly string[];
};

export const ACTIONS = {
  // ideas
  "start-idea": { label: "Start this idea", words: ["new", "create"] },
  "open-idea": { label: "Open the idea", tools: ["idea_read"] },
  "more-ideas": { label: "Show more ideas" },
  "delete-idea": { label: "Delete this idea", words: ["remove", "trash"] },
  // its page
  "edit-page": { label: "Edit the page", words: ["write", "change"], keys: "e", tools: ["idea_save_page"] },
  "save-page": { label: "Save the page", keys: "mod+s", typing: true, tools: ["idea_save_page"] },
  "undo-typing": { label: "Undo what you typed", words: ["back", "revert"] },
  "stop-editing": { label: "Stop editing", words: ["cancel", "drop"] },
  "show-mine": { label: "Show my wording", words: ["mine", "keep"] },
  "show-theirs": { label: "Show the other wording", words: ["theirs", "keep"] },
  "keep-writing": { label: "Keep writing", words: ["edit"] },
  "undo-change": { label: { Undo: "Undo the last change", "Undo that": "Bring the change back" }, words: ["revert", "back"] },
  "see-change": { label: "See what the last change was", words: ["diff", "difference"] },
  "open-older": { label: "Open the wording before it" },
  // comments and suggested changes
  "comment-page": { label: "Comment on the page", words: ["note", "feedback", "suggest"], keys: "c" },
  "comment-words": { label: "Comment on the words you picked", words: ["note"], tools: ["idea_comment"] },
  "comment-whole": { label: "Comment on all of the page", words: ["note"], tools: ["idea_comment"] },
  "suggest-words": { label: "Suggest a change to the words you picked", words: ["edit", "reword"], tools: ["idea_suggest"] },
  "ask-about-words": { label: "Ask Teumi about the words you picked", words: ["question"] },
  "look-it-over": { label: "Have Teumi look the page over", words: ["review", "comment", "feedback"], tools: ["idea_comment", "idea_suggest"] },
  "draft-change": { label: "Draft the change for me", words: ["teumi", "reword"], tools: ["idea_suggest"] },
  "send-comment": { label: { "Add comment": "Add your comment", "Suggest it": "Suggest the change you wrote" }, words: ["save"] },
  "stop-comment": { label: "Drop the comment you are writing", words: ["cancel"] },
  "close-comment": { label: "Close the comment", words: ["cancel"] },
  "answer-comment": { label: "Answer", words: ["reply", "comment"], tools: ["idea_comment"] },
  "send-answer": { label: "Send your answer to the comment", words: ["reply"] },
  "comment-with-answer": { label: "Make your answer a comment", words: ["deleted"] },
  "stop-answer": { label: "Drop your answer", words: ["cancel"] },
  "settle-comment": { label: { Done: "Mark as done:", "Open again": "Open again:" }, words: ["comment", "resolve", "reopen"] },
  "delete-comment": { label: "Delete the comment", words: ["remove"] },
  "more-of-comment": { label: "Show everything you can do with", words: ["comment", "more"] },
  "accept-change": { label: "Accept the change", words: ["yes", "apply", "suggestion"] },
  "decline-change": { label: "Decline the change", words: ["no", "reject", "suggestion"] },
  "reopen-change": { label: "Open again the change", words: ["suggestion", "declined"] },
  "refit-change": { label: "Ask Teumi to fit in the change", words: ["suggestion", "again"], tools: ["idea_suggest"] },
  "send-comments": { label: "Send the comments to Teumi", words: ["ask", "go through", "agent"] },
  "pick-comments": { label: { "Pick which": "Pick which comments go to Teumi", Cancel: "Send all new comments after all" }, words: ["choose"] },
  "settled-comments": { label: "Show or hide the settled comments", words: ["done", "accepted", "declined"] },
  // earlier wordings
  "earlier-wordings": { label: "Earlier wordings", words: ["history", "versions"], keys: "h" },
  "open-wording": { label: "Open the wording" },
  "use-wording": { label: "Go back to this wording", words: ["restore", "revert"] },
  "compare-wording": { label: { "See what changed": "See what this wording changed", "Show the page": "Show this wording's page" }, words: ["diff", "difference"] },
  "delete-wording": { label: "Delete this wording", words: ["remove"] },
  // the app that is made from it
  "build-it": { label: { "Build it": "Build this idea", "Build it again": "Build this idea again" }, words: ["code", "app", "make", "brief", "task"] },
  "build-with": { label: "Build this idea with", words: ["model", "claude", "cost"] },
  "open-app": { label: "Open the app of", words: ["try", "preview", "see", "build"] },
  "open-build": { label: "Open the task of", words: ["build", "code"] },
  "open-build-pull": { label: "Open the pull request", words: ["github", "code"] },
  // Teumi
  "draft-page": { label: "Draft the page for me", words: ["write", "teumi", "fill"], tools: ["idea_save_page"] },
  "answer-teumi": { label: "Answer", words: ["pick", "choose", "reply"] },
  "just-decide": { label: "Just decide for me", words: ["answer", "you pick"] },
  "interview-me": { label: "Interview me about this idea", words: ["ask", "questions", "talk"], tools: ["idea_save_page"] },
  "draft-detours": { label: "Suggest side thoughts", words: ["side thought", "teumi", "suggest"], tools: ["idea_detour"] },
  "pull-out": { label: "Pull out what matters from the files", words: ["summary", "read", "teumi"], tools: ["idea_save_page"] },
  "see-page": { label: "See the page", words: ["read", "look"] },
  "ask-teumi": { label: "Ask Teumi about this idea", words: ["chat", "question", "agent"], keys: "/" },
  "send-question": { label: "Send your question", words: ["ask"] },
  "leave-file-out": { label: "Ask without the file", words: ["remove"] },
  "start-over": { label: "Start a new conversation", words: ["fresh", "clear"] },
  "earlier-conversations": { label: { "Earlier conversations": "Show earlier conversations about this idea", "Hide earlier conversations": "Hide earlier conversations" }, words: ["history", "before", "old", "chat"] },
  "open-conversation": { label: { Open: "Read the conversation", Close: "Close the conversation" }, words: ["earlier", "chat"] },
  "ask-again": { label: "Ask it again in a new conversation", words: ["retry", "try again", "reconnect"] },
  "ask-restart": { label: "Start the cloud computer and ask again", words: ["wake", "stuck", "not answering", "retry"] },
  "ask-once-more": { label: "Have Teumi try once more", words: ["retry", "try again"] },
  "stop-teumi": { label: "Stop Teumi", words: ["cancel", "interrupt"] },
  "ask-in-cloud": { label: "Ask in the cloud", words: ["computer off", "phone"] },
  "answer-from": { label: "Have Teumi answer from", words: ["computer", "cloud", "place"] },
  "renew-cloud": { label: "Sign in again for Teumi in the cloud", words: ["renew", "ended"] },
  "add-computer": { label: "Add a computer that can answer", words: ["connect"] },
  // sketches
  "show-me": { label: "Show me: have a sketch made", words: ["mockup", "page", "draw"], tools: ["idea_save_sketch"] },
  "sketch-link-on": { label: "Share with a link:", words: ["turn on", "public", "sketch"] },
  "sketch-link-version": { label: "Show on the link:", words: ["share", "update", "public", "sketch"] },
  "sketch-link-off": { label: "Turn off the link of", words: ["share", "sketch"] },
  "open-sketch": { label: "Open the sketch", tools: ["idea_read_sketch"] },
  "copy-sketch-link": { label: "Copy the link of", words: ["share", "sketch"] },
  "older-sketches": { label: { "Earlier versions": "Show earlier versions of", "Hide earlier versions": "Hide earlier versions of" }, words: ["sketch", "history"] },
  "delete-sketch": { label: "Delete the sketch", words: ["remove"] },
  // detours
  "start-detour": { label: "Start a side thought", words: ["detour", "go off", "side thought", "tangent", "branch"], keys: "n" },
  "go-off": { label: "Start this side thought", words: ["new"], tools: ["idea_detour"] },
  "stay-here": { label: "Start no side thought", words: ["cancel"] },
  "go-off-on-thought": { label: "Explore", words: ["thought", "side thought", "detour", "go off"] },
  "open-detour": { label: "Open the side thought", words: ["detour"] },
  "finished-detours": { label: "Show or hide the finished side thoughts" },
  "open-main": { label: "Go to the idea it went off from:", words: ["back", "main"] },
  "bring-detour-back": { label: "Bring back some of this side thought", words: ["merge", "fold", "return"], keys: "b" },
  "bring-these-back": { label: "Bring back the parts you picked", tools: ["idea_bring_back"] },
  "make-main": { label: "Make this the main idea", words: ["real", "swap", "detour"], tools: ["idea_detour"] },
  "make-own": { label: "Make this an idea of its own", words: ["separate", "split", "detour"], tools: ["idea_detour"] },
  "drop-detour": { label: "Leave this side thought as it is", words: ["drop", "finish"], tools: ["idea_detour"] },
  "reopen-detour": { label: "Go on with this side thought", words: ["again", "open"], tools: ["idea_detour"] },
  // talks
  "paste-talk": { label: "Paste notes or a transcript", words: ["add", "talk"] },
  "add-talk": { label: "Add these notes", words: ["save"] },
  "upload-talk": { label: "Upload a recording", words: ["talk", "voice memo", "add"] },
  "open-talk": { label: "Open the notes", tools: ["idea_read_talk"] },
  "split-newest": { label: "Pick out what matters in the newest notes", words: ["split", "thoughts", "talk"], tools: ["idea_save_thoughts"] },
  "split-talk": { label: { "Pick out what matters": "Pick out what matters in these notes", "Pick out more": "Pick out more from these notes" }, tools: ["idea_save_thoughts"] },
  "clear-thoughts": { label: "Start picking out afresh", words: ["remove", "clear"] },
  "delete-talk": { label: "Delete these notes", words: ["remove"] },
  "read-again": { label: "Read the recording again", words: ["retry", "text"] },
  // thoughts
  "hear-thought": { label: { "Hear it": "Hear", Pause: "Pause" }, words: ["play", "listen", "thought"] },
  "ask-about-thought": { label: "Ask about", words: ["thought", "teumi"] },
  "open-thought": { label: "Open the notes of", words: ["thought", "where"] },
  "delete-thought": { label: "Delete the thought", words: ["remove"] },
  "more-of-thought": { label: "Show everything you can do with", words: ["thought", "more"] },
  "all-thoughts": { label: "Show all or less of what stood out" },
  // the sentence that is chosen in a talk
  "hear-sentence": { label: { Play: "Play the chosen sentence", Pause: "Pause the recording" }, words: ["hear", "listen"] },
  "keep-thought": { label: "Keep the chosen sentence", tools: ["idea_save_thoughts"] },
  "longer-thought": { label: "Choose the next sentence too", words: ["add", "more"] },
  "close-sentence": { label: "Let go of the chosen sentence", words: ["close"] },
  // files
  "add-file": { label: "Add a file", words: ["upload", "photo", "pdf", "attach"] },
  "play-file": { label: { Play: "Play", Pause: "Pause" }, words: ["hear", "listen", "file"] },
  "ask-about-file": { label: "Ask Teumi about", words: ["file"] },
  "file-text": { label: "Get the text of", words: ["transcribe", "recording", "talk"] },
  "open-file": { label: "Open the file", words: ["download"] },
  "delete-file": { label: "Delete the file", words: ["remove"] },
  "send-again": { label: "Try again to send", words: ["retry", "upload"] },
  "stop-sending": { label: "Stop sending", words: ["remove", "upload", "cancel"] },
  // recording
  talk: { label: "Talk to Teumi about this idea", words: ["voice", "speak", "microphone", "say", "dictate"], keys: "t" },
  "keep-to-myself": { label: "Keep what I said, and send it to nobody", words: ["cancel", "stop", "talk"] },
  "send-said": { label: "Send what I said to Teumi", words: ["retry", "talk"] },
  record: { label: "Record", words: ["talk", "voice", "microphone", "speak"] },
  "stop-recording": { label: "Stop recording" },
  "leave-microphone": { label: "Leave the microphone off", words: ["cancel", "talk", "record"] },
  "save-recording": { label: "Try again to save the recording", words: ["retry"] },
  "download-recording": { label: "Download the recording" },
  "drop-recording": { label: "Remove the recording", words: ["delete"] },
  "keep-recording": { label: "Keep the recording" },
  // what was deleted
  "recently-deleted": { label: "Show or hide what was recently deleted", words: ["trash", "restore", "undelete"] },
  "bring-back": { label: "Bring back", words: ["restore", "undelete", "trash"] },
  "delete-for-good": { label: "Delete for good:", words: ["remove", "purge"] },
} as const satisfies Record<string, Action>;

export type ActionId = keyof typeof ACTIONS;
