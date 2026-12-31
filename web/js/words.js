// What went wrong, for people.
import { tr } from "./i18n.js";

export function why(code) {
  switch (code) {
    case "": return "";
    case "disabled": return tr("Joining from the browser is turned off at the moment.");
    case "notFound": return tr("This server can't be joined from here. Ask its owner for an invite link.");
    case "offline": return tr("This server is not running.");
    case "badNick": return tr("The server did not accept this nickname. Use 3 to 30 characters.");
    case "name_taken": return tr("This name has an account on this server. Enter its password, or pick another nickname.");
    case "bad_account": return tr("Wrong account password.");
    case "bad_password": return tr("Wrong server password.");
    case "slow": case "too_many_tries": return tr("Too many attempts. Wait a few minutes, then try again.");
    case "banned": return tr("You are banned from this server. If you just reconnected several times, wait a few minutes.");
    case "kicked": return tr("You were kicked from this server.");
    case "server_full": return tr("This server is full.");
    case "busy": return tr("Many people are joining. Try again in a minute.");
    case "already_connected": return tr("You are already connected to this server too many times.");
    case "away": return tr("You were away for a while, so the call has ended.");
    case "mic": return tr("Allow the microphone for this page in the settings of your iPhone, then try again.");
    case "old": return tr("This iPhone's software is too old. DuskHope needs iOS 26 or newer.");
    case "insecure": return tr("DuskHope needs a secure (https) address.");
    case "network": case "unavailable": return tr("Could not reach voiceteam.ir. Check your internet connection.");
    case "lost": case "gone": return tr("Connection lost before the server answered. Try again.");
    default: return tr("The server did not answer. Check the address, or try again in a moment.");
  }
}

/** What a DuskHope server says, in its own words. */
export function said(message) {
  const text = ofServer(message);
  return text[0].toUpperCase() + text.slice(1);
}

function ofServer(message) {
  switch (message) {
    case "you are not allowed to do that": return tr("you are not allowed to do that");
    case "there is already a channel with this name": return tr("there is already a channel with this name");
    case "this server has no room for more channels": return tr("this server has no room for more channels");
    case "a channel can't be in there": return tr("a channel can't be in there");
    case "a channel needs a name": return tr("a channel needs a name");
    case "they need an account for that": return tr("they need an account for that");
    case "somebody else is here with the same name": return tr("somebody else is here with the same name");
    case "the password is too short or too long": return tr("the password is too short or too long");
    case "too many wrong passwords, try again in a minute": return tr("Too many attempts. Wait a few minutes, then try again.");
    case "The server did not accept this key: it is wrong or has already been used.": return tr("The server did not accept this key: it is wrong or has already been used.");
    default: return tr("That did not work.");
  }
}

export function notice(code, message) {
  switch (code) {
    case "channel_password": return tr("That was not the right password.");
    case "channel_closed": return tr("This channel is not open to you.");
    case "idle_moved": return tr("You did nothing for a while, so the server moved you.");
    case "channel_full": return tr("This channel is full.");
    case "no_permission": return tr("You don't have the permission for that here.");
    case "too_fast": return tr("That was too fast. Wait a moment.");
    case "person_gone": return tr("They are no longer connected.");
    case "noMic": return tr("Microphone not available");
    default: return said(message);
  }
}
