"""Fit the phase- and gradient-conditioned 2x filters used by the Rust upsampler."""
from pathlib import Path
import random

from PIL import Image, ImageOps

ROOT = Path(__file__).resolve().parents[2]
IMAGES = [
    'TestAssets/StudioRobot/Blender-reference-solid.png',
    'rust/assets/beaver-app-icon-v1.png',
    'rust/assets/beaver-project-icon.png',
    'rust/tests/fixtures/OpenPBRStudy/checker.png',
]


def orientation(patch):
    dx = patch[5] - patch[3]
    dy = patch[7] - patch[1]
    x, y = abs(dx), abs(dy)
    if max(x, y) < 0.015:
        return 0
    if x > y * 2:
        return 1
    if y > x * 2:
        return 2
    return 3 if dx * dy > 0 else 4


def solve(matrix, target):
    rows = [row[:] + [value] for row, value in zip(matrix, target)]
    for col in range(9):
        pivot = max(range(col, 9), key=lambda row: abs(rows[row][col]))
        rows[col], rows[pivot] = rows[pivot], rows[col]
        div = rows[col][col]
        rows[col] = [value / div for value in rows[col]]
        for row in range(9):
            if row != col:
                scale = rows[row][col]
                rows[row] = [a - scale * b for a, b in zip(rows[row], rows[col])]
    return [row[-1] for row in rows]


def main():
    rng = random.Random(8172)
    matrices = [[[0.0] * 9 for _ in range(9)] for _ in range(20)]
    targets = [[0.0] * 9 for _ in range(20)]
    for relative_path in IMAGES:
        with Image.open(ROOT / relative_path) as source:
            image = ImageOps.grayscale(source)
        image.thumbnail((768, 768))
        w, h = image.width // 2, image.height // 2
        high = image.crop((0, 0, w * 2, h * 2)).load()
        low = image.crop((0, 0, w * 2, h * 2)).resize((w, h), Image.Resampling.BOX).load()
        for _ in range(30000):
            x, y = rng.randrange(1, w - 1), rng.randrange(1, h - 1)
            patch = [low[x + dx, y + dy] / 255 for dy in (-1, 0, 1) for dx in (-1, 0, 1)]
            if max(patch) - min(patch) < 0.008:
                continue
            cls = orientation(patch)
            for phase in range(4):
                index = cls * 4 + phase
                signal = high[x * 2 + phase % 2, y * 2 + phase // 2] / 255
                for i, value in enumerate(patch):
                    targets[index][i] += value * signal
                    for j, other in enumerate(patch):
                        matrices[index][i][j] += value * other
    output = ROOT / 'rust/src/upsample_filters.in'
    with output.open('w') as file:
        file.write('[\n')
        for index, (matrix, target) in enumerate(zip(matrices, targets)):
            phase = index % 4
            dx, dy = (-1 if phase % 2 == 0 else 1), (-1 if phase < 2 else 1)
            prior = [0.0] * 9
            for x, y, weight in [(0, 0, .5625), (dx, 0, .1875), (0, dy, .1875), (dx, dy, .0625)]:
                prior[(y + 1) * 3 + x + 1] = weight
            for i, row in enumerate(matrix):
                # Preserve constant signals and regularize toward bilinear.
                for j in range(9):
                    row[j] += 500.0
                row[i] += 1.0
                target[i] += 500.0 + prior[i]
            weights = solve(matrix, target)
            normalization = sum(weights)
            data = ', '.join(f'{value / normalization:.7f}' for value in weights)
            file.write(f'    [{data}],\n')
        file.write(']\n')


if __name__ == '__main__':
    main()
