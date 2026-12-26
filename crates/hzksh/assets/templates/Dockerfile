FROM debian:stable-slim

WORKDIR /app
COPY . .

# Run as a user, not root.
RUN useradd --create-home app
USER app

CMD ["./start"]
