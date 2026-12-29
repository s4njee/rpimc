#!/usr/bin/env python3
"""Make a small library to develop against, without owning any films.

    tools/demo-library.py DIR        # needs Pillow: pip install pillow

Writes DIR/movies and DIR/shows: open films and public-domain classics as
tiny placeholder files with an NFO, a drawn poster and a backdrop each, and
DIR/config.toml to run rpimc on them:

    cargo run -p rpimc -- --config DIR/config.toml

Nothing here plays; the files only give the scanner and the UI something to
show. The artwork is generated, not taken from the films.
"""

import colorsys
import pathlib
import random
import sys
from xml.sax.saxutils import escape

try:
    from PIL import Image, ImageDraw, ImageFont
except ImportError:
    sys.exit("demo-library.py needs Pillow: pip install pillow")

ROOT = pathlib.Path(__file__).resolve().parent.parent
FONT = ROOT / "web/public/fonts/Archivo-800.ttf"

# Title, year, minutes, genres, plot.
MOVIES = [
    ("A Trip to the Moon", 1902, 13, "Adventure, Sci-Fi", "Astronomers fire themselves at the Moon in a shell and meet the people who live there."),
    ("Agent 327 Operation Barbershop", 2017, 4, "Animation, Action", "A Dutch secret agent follows a lead into a barber's shop and gets more than a shave."),
    ("Big Buck Bunny", 2008, 10, "Animation, Comedy", "A large and gentle rabbit is pestered by three rodents, and plans his answer with care."),
    ("Caminandes Llamigos", 2016, 3, "Animation, Comedy", "Koro the llama and a penguin fight over the last berries of winter."),
    ("Charade", 1963, 113, "Comedy, Mystery", "A widow in Paris is chased by men who want the fortune her husband stole."),
    ("Charge", 2022, 4, "Animation, Sci-Fi", "In a frozen city a man breaks into a factory for the energy he needs to live."),
    ("Coffee Run", 2020, 3, "Animation, Romance", "Fuelled by caffeine, a young woman runs through the memories of a relationship."),
    ("Cosmos Laundromat", 2015, 12, "Animation, Drama", "A sheep with nothing left to hope for is offered as many other lives as he likes."),
    ("Elephants Dream", 2006, 11, "Animation, Fantasy", "Two men explore a vast machine, and do not agree on what they are seeing."),
    ("His Girl Friday", 1940, 92, "Comedy, Romance", "A newspaper editor will do anything to stop his best reporter, and former wife, from leaving."),
    ("Metropolis", 1927, 153, "Drama, Sci-Fi", "In a city split between thinkers and workers, the master's son goes below and cannot come back unchanged."),
    ("Night of the Living Dead", 1968, 96, "Horror", "Strangers barricade a farmhouse as the dead begin to walk."),
    ("Nosferatu", 1922, 94, "Horror", "An estate agent travels to sell a house to a count who sleeps by day."),
    ("Safety Last", 1923, 74, "Comedy", "A shop assistant promises a stunt that will draw a crowd, and has to climb the building himself."),
    ("Sherlock Jr", 1924, 45, "Comedy", "A projectionist who would be a detective falls asleep and walks into the film."),
    ("Sintel", 2010, 15, "Animation, Fantasy", "A young woman searches the world for the small dragon that was taken from her."),
    ("Spring", 2019, 8, "Animation, Fantasy", "A shepherd girl and her dog face ancient spirits to let the season turn."),
    ("Sprite Fright", 2021, 10, "Animation, Horror", "Teenagers on a trip to the woods meet small, cheerful creatures with a grudge."),
    ("Tears of Steel", 2012, 12, "Sci-Fi", "Fighters gather in Amsterdam to replay the past and save the present from robots."),
    ("The General", 1926, 79, "Comedy, Action", "An engine driver chases the spies who stole his locomotive, with his sweetheart aboard."),
    ("The Kid", 1921, 53, "Comedy, Drama", "A tramp raises an abandoned child, until the authorities take notice."),
]

SHOWS = [
    ("Caminandes", 2013, "Koro the llama lives in Patagonia, where every road, fence and berry has a catch.",
     {1: ["Llama Drama", "Gran Dillama", "Llamigos"]}),
    ("The Open Reel", 2020, "A made-up series about a village cinema and the people who keep its projector running.",
     {1: ["The Lamp", "Two Tickets", "Change-over", "The Missing Can", "Matinee"],
      2: ["Reopening", "Sound on Film", "The Critic", "Last Row"]}),
]


def colours(title):
    rng = random.Random(title)
    hue = rng.random()
    shade = lambda h, s, v: tuple(int(c * 255) for c in colorsys.hsv_to_rgb(h % 1, s, v))
    return shade(hue, 0.6, 0.55), shade(hue + 0.12, 0.75, 0.16), shade(hue + 0.5, 0.45, 0.85), rng


def picture(title, size, circles):
    """A two-colour gradient with a few soft discs, always the same for a title."""
    top, bottom, accent, rng = colours(title)
    w, h = size
    column = Image.new("RGB", (1, h))
    for y in range(h):
        t = y / h
        column.putpixel((0, y), tuple(int(a + (b - a) * t) for a, b in zip(top, bottom)))
    image = column.resize(size).convert("RGBA")
    for _ in range(circles):
        layer = Image.new("RGBA", size)
        r = rng.randint(w // 8, w // 2)
        x, y = rng.randint(0, w), rng.randint(0, int(h * 0.7))
        ImageDraw.Draw(layer).ellipse((x - r, y - r, x + r, y + r), fill=(*accent, rng.randint(25, 70)))
        image = Image.alpha_composite(image, layer)
    return image


def poster(title, year, path):
    image = picture(title, (500, 750), 4)
    draw = ImageDraw.Draw(image)
    font = ImageFont.truetype(str(FONT), 58)
    lines, line = [], ""
    for word in title.split():
        if line and draw.textlength(f"{line} {word}", font=font) > 420:
            lines.append(line)
            line = word
        else:
            line = f"{line} {word}".strip()
    lines.append(line)
    y = 690 - 62 * len(lines)
    draw.text((42, y - 48), str(year), font=ImageFont.truetype(str(FONT), 30), fill=(255, 255, 255, 170))
    for text in lines:
        draw.text((40, y), text, font=font, fill="white")
        y += 62
    image.convert("RGB").save(path, quality=88)


def nfo(tag, fields):
    body = "".join(f"  <{k}>{escape(str(v))}</{k}>\n" for k, v in fields)
    return f'<?xml version="1.0" encoding="UTF-8"?>\n<{tag}>\n{body}</{tag}>\n'


def main():
    if len(sys.argv) != 2 or sys.argv[1].startswith("-"):
        sys.exit(__doc__)
    out = pathlib.Path(sys.argv[1]).resolve()
    for title, year, minutes, genres, plot in MOVIES:
        folder = out / "movies" / f"{title} ({year})"
        folder.mkdir(parents=True, exist_ok=True)
        (folder / f"{title} ({year}).mkv").write_bytes(b"demo")
        fields = [("title", title), ("year", year), ("runtime", minutes), ("plot", plot)]
        fields += [("genre", g) for g in genres.split(", ")]
        (folder / "movie.nfo").write_text(nfo("movie", fields), encoding="utf-8")
        poster(title, year, folder / "poster.jpg")
        picture(title, (1920, 1080), 6).convert("RGB").save(folder / "fanart.jpg", quality=85)
    for title, year, plot, seasons in SHOWS:
        folder = out / "shows" / title
        for number, episodes in seasons.items():
            season = folder / f"Season {number}"
            season.mkdir(parents=True, exist_ok=True)
            for i, name in enumerate(episodes, 1):
                stem = f"{title} - S{number:02}E{i:02} - {name}"
                (season / f"{stem}.mkv").write_bytes(b"demo")
                about = f"Episode {i} of season {number}."
                (season / f"{stem}.nfo").write_text(
                    nfo("episodedetails", [("title", name), ("plot", about)]), encoding="utf-8")
        (folder / "tvshow.nfo").write_text(
            nfo("tvshow", [("title", title), ("plot", plot), ("premiered", f"{year}-01-01")]), encoding="utf-8")
        poster(title, year, folder / "poster.jpg")
        picture(title, (1920, 1080), 6).convert("RGB").save(folder / "fanart.jpg", quality=85)
    paths = {name: (out / name).as_posix() for name in ("movies", "shows")}
    (out / "config.toml").write_text(
        f'[library]\ndb = "{out.as_posix()}/library.db"\nart_cache = "{out.as_posix()}/art"\n\n'
        f'[[library.sources]]\nname = "Films"\npath = "{paths["movies"]}"\nkind = "movies"\n\n'
        f'[[library.sources]]\nname = "Shows"\npath = "{paths["shows"]}"\nkind = "shows"\n', encoding="utf-8")
    print(f"{len(MOVIES)} films and {len(SHOWS)} shows in {out}\nrun: cargo run -- --config {out.as_posix()}/config.toml")


if __name__ == "__main__":
    main()
