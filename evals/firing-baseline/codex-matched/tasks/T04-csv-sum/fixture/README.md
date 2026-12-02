# csvsum

`python3 csvsum.py FILE COLUMN` reads a CSV file with a header row, sums the numeric values in the named column, and prints the total on its own line using `%g` formatting. Blank cells in the column count as 0. Example: a file with header `name,amount` and rows `a,2` / `b,3` prints `5` for column `amount`.
