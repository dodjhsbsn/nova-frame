"""Pure Python decision oracle. Only synthetic headers and event counts."""
import sys


def decisions(seed):
    state = seed

    def draw():
        nonlocal state
        state = (6364136223846793005 * state + 1442695040888963407) % (1 << 64)
        return state >> 16

    depth = 0
    target = bytes.fromhex("020000000002")
    for _ in range(4096):
        case = draw() % 12
        length = [0, 59, 60, 1514, 1515][case] if case < 5 else draw() % 1536
        for _ in range(18, length, 8):
            draw()
        src = bytes.fromhex("020000000001")
        dst = target
        kind = 0x88B5
        change = draw() % 12
        if change == 0:
            kind = 0x8100
        elif change == 1:
            kind = 1
        elif change == 2:
            src = bytes.fromhex("030000000001")
        elif change == 3:
            dst = bytes([255]) * 6
        elif change == 4:
            kind = draw() % 65536
        elif change == 5:
            header = bytes(draw() % 256 for _ in range(14))
            dst, src, kind = header[:6], header[6:12], int.from_bytes(header[12:], "big")
        elif change == 6:
            src = target

        if not 60 <= length <= 1514:
            code = 1
        elif kind < 1536:
            code = 2
        elif kind in (0x8100, 0x88A8, 0x9100):
            code = 3
        elif dst != target:
            code = 4
        elif src[0] & 1 or src in (bytes(6), target):
            code = 5
        elif kind != 0x88B5:
            code = 6
        elif depth == 64:
            code = 7
        else:
            code = 0
            depth += 1
        if draw() % 4 == 0 and depth:
            depth -= 1
        action = draw() % 8
        wire = 0
        if action == 7:
            draw()
            wire = 60
        elif action == 1 and length <= 1500:
            wire = max(60, length + 14)
        elif action == 6 and length <= 46:
            wire = 60
        yield f"{code} {depth} {wire}"


if __name__ == "__main__":
    for row in decisions(int(sys.argv[1])):
        print(row)
