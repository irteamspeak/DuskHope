package app.duskhope.client;

/** The language of the texts shown from Java. The app's other texts are in i18n.rs, which decides. */
final class Texts {
    private static volatile boolean persian;

    static void usePersian(boolean on) {
        persian = on;
    }

    static String of(String english, String inPersian) {
        return persian ? inPersian : english;
    }
}
